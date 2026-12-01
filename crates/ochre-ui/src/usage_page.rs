//! T3's Usage page (`components/usage/*`): what the agents cost and processed (from their own
//! logs), by provider, model and day or hour, and their subscription limit windows. Opened from
//! the sidebar, the palette or Ctrl+U; `c` / `t` / `l` switch the metric and Ctrl+Shift+1..4
//! the period.

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};
use ochre_engine::usage::limits::{LimitWindow, Limits};
use ochre_engine::usage::{ModelRow, Provider, Summary, View, Window};
use rune::{Color, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, Kit, SegmentedControl, Switch, TextInput,
};

use crate::app::{AppState, Incoming};
use crate::icons;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Metric {
    Cost,
    Tokens,
    #[default]
    Limits,
}

const PERIODS: [(u32, &str); 4] = [
    (1, "Past 24h"),
    (7, "7 days"),
    (30, "30 days"),
    (90, "90 days"),
];

/// The page's state; the metric, period and hidden providers are kept in settings.
#[derive(Default)]
pub(crate) struct UsagePage {
    pub(crate) open: bool,
    /// The summary on screen, and whether a newer one is on its way.
    pub(crate) summary: Option<Summary>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    seq: u64,
    pub(crate) breakdown_time: bool,
    pub(crate) hover: Option<usize>,
    pub(crate) model: Option<(Provider, String)>,
    /// The consent question's switches.
    pub(crate) access: BTreeMap<Provider, bool>,
    pub(crate) limits_now: i64,
    pub(crate) prices: Option<PriceEditor>,
    pub(crate) reveal_email: bool,
    /// Where an edit lands when its row is gone.
    scratch: TextEdit,
}

/// One row of the model prices editor.
#[derive(Clone, Default)]
pub(crate) struct PriceRow {
    pub(crate) model: TextEdit,
    pub(crate) existing: bool,
    pub(crate) alias: TextEdit,
    /// input, output, cache read, cache write.
    pub(crate) prices: [TextEdit; 4],
    pub(crate) reset: bool,
}

#[derive(Clone, Default)]
pub(crate) struct PriceEditor {
    pub(crate) rows: Vec<PriceRow>,
    pub(crate) error: Option<String>,
    pub(crate) models: Vec<String>,
}

// ---- Formatting (T3's usageFormat.ts) ----

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `$1,234.57`.
pub(crate) fn usd(v: f64) -> String {
    let cents = (v.abs() * 100.0).round() as u64;
    format!(
        "{}${}.{:02}",
        if v < 0.0 && cents > 0 { "-" } else { "" },
        group(cents / 100),
        cents % 100
    )
}

/// `950`, `1.50K`, `12.3K`, `123K`, `1.23M` (T3's `formatTokens`).
pub(crate) fn tokens(v: f64) -> String {
    let r = v.round();
    if r.abs() < 1000.0 {
        return group(r.abs() as u64);
    }
    let units = ["K", "M", "B", "T"];
    let mut scaled = r / 1000.0;
    let mut unit = 0;
    let text = |x: f64| {
        let digits = if x.abs() >= 100.0 {
            0
        } else if x.abs() >= 10.0 {
            1
        } else {
            2
        };
        let s = format!("{x:.digits$}");
        if s.contains('.') && s.trim_end_matches('0').ends_with('.') {
            s.split('.').next().unwrap_or(&s).to_owned()
        } else {
            s
        }
    };
    loop {
        let shown: f64 = text(scaled).parse().unwrap_or(scaled);
        if shown.abs() >= 1000.0 && unit + 1 < units.len() {
            scaled /= 1000.0;
            unit += 1;
            continue;
        }
        return format!("{}{}", text(scaled), units[unit]);
    }
}

/// `12.5%`, `<0.1%`, `>99.9%` of a share in 0..1.
pub(crate) fn percent(share: f64) -> String {
    let p = share * 100.0;
    if p > 0.0 && p < 0.1 {
        "<0.1%".into()
    } else if p < 100.0 && p > 99.9 {
        ">99.9%".into()
    } else {
        format!("{p:.1}%")
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Mar 4`.
fn day_short(day: &str) -> String {
    let mut parts = day.split('-').skip(1);
    let m: usize = parts.next().and_then(|m| m.parse().ok()).unwrap_or(1);
    let d: u32 = parts.next().and_then(|d| d.parse().ok()).unwrap_or(1);
    format!("{} {d}", MONTHS[(m.max(1) - 1).min(11)])
}

/// `3 PM`.
fn hour_short(ts: i64) -> String {
    Local
        .timestamp_millis_opt(ts)
        .earliest()
        .map(|t| t.format("%-I %p").to_string())
        .unwrap_or_default()
}

/// `Mar 4, 3 PM`.
fn date_time_short(ts: i64) -> String {
    Local
        .timestamp_millis_opt(ts)
        .earliest()
        .map(|t| {
            format!(
                "{}, {}",
                day_short(&t.format("%Y-%m-%d").to_string()),
                hour_short(ts)
            )
        })
        .unwrap_or_default()
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", group(n), if n == 1 { one } else { many })
}

/// The provider's colour on this theme.
fn provider_color(p: Provider, kit: &Kit) -> Color {
    p.color().map_or(kit.c.text_base, crate::theme::color)
}

fn provider_icon(p: Provider) -> (&'static rune::Icon, Option<Color>) {
    match p {
        Provider::Claude => (&icons::CLAUDE, Some(crate::theme::color("#d97757"))),
        Provider::Grok => (&icons::BOLT, None),
        Provider::Opencode => (&icons::OPENCODE, None),
        Provider::Codex => (&icons::CODE, None),
    }
}

fn logo(p: Provider, size: f32, kit: &Kit) -> El {
    let (i, c) = provider_icon(p);
    rune::icon(i, size).color(c.unwrap_or(kit.c.icon_muted))
}

// ---- The page ----

pub(crate) fn page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let u = &state.usage_page;
    let metric = state.usage_metric();
    let header = header(state, kit);
    let body: El = if !state.usage_access_requests().is_empty() {
        access_question(state, kit)
    } else if metric == Metric::Limits {
        limits_view(state, kit)
    } else {
        match &u.summary {
            None if u.error.is_some() => muted_center(u.error.clone().unwrap_or_default(), kit),
            None => muted_center("Scanning…".into(), kit),
            Some(s) => overview(state, s, metric, kit),
        }
    };
    model_dialog(state, kit, overlays);
    prices_dialog(state, kit, overlays);
    col()
        .key("usage-page")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(kit.c.bg_base)
        .child(header)
        .child(
            col()
                .key("usage-body")
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .px(24.0)
                .pt(20.0)
                .pb(32.0)
                .child(body.w_full().max_w(1200.0)),
        )
}

/// T3's 3xl–4xl semibold figures.
fn big_font(kit: &Kit) -> rune::TextStyle {
    rune::TextStyle {
        size: 30.0,
        line_height: 36.0,
        ..kit.ty.ui_medium
    }
}

fn muted_center(t: String, kit: &Kit) -> El {
    col()
        .w_full()
        .py(48.0)
        .center()
        .child(text(t).font(kit.ty.small).color(kit.c.text_muted).wrap())
}

fn header(state: &AppState, kit: &Kit) -> El {
    let metric = state.usage_metric();
    let prefs = &state.settings.usage_page;
    let hidden = &prefs.hidden_providers;
    let filter_label = match Provider::ALL.len() - hidden.len() {
        n if n == Provider::ALL.len() => "All providers".to_owned(),
        0 => "No providers".to_owned(),
        1 => Provider::ALL
            .into_iter()
            .find(|p| !hidden.contains(p))
            .map_or_else(String::new, |p| p.label().to_owned()),
        n => format!("{n} providers"),
    };
    let filter = row()
        .key("usage-provider-filter")
        .role("button")
        .label("Providers")
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(|_: &mut AppState, tx: &mut Tx| {
            tx.popup_menu(
                provider_menu_items(),
                "usage-provider-filter",
                |state: &mut AppState, picked, _| {
                    if let Some(p) = picked {
                        state.toggle_usage_provider(p);
                    }
                },
            );
        })
        .child(
            text(filter_label)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    let mut left = row()
        .gap(6.0)
        .center_y()
        .child(text("Usage").font(kit.ty.ui_medium).color(kit.c.text_base))
        .child(text("/").font(kit.ty.ui).color(kit.c.text_faint))
        .child(filter);
    if metric != Metric::Limits
        && let Some(w) = state
            .usage_page
            .summary
            .as_ref()
            .and_then(|s| s.window.clone())
    {
        let range = if w.hourly {
            format!(
                "{} to {}",
                date_time_short(w.since_ms),
                date_time_short(w.until_ms)
            )
        } else {
            format!("{} to {}", day_short(&w.since_day), day_short(&w.until_day))
        };
        left = left.child(
            text(range)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .pl(12.0),
        );
    }
    let period_index = PERIODS
        .iter()
        .position(|(d, _)| *d == prefs.window_days)
        .unwrap_or(2);
    let mut right = row().gap(8.0).center_y();
    if metric != Metric::Limits {
        let labels: Vec<&str> = PERIODS.iter().map(|(_, l)| *l).collect();
        let mut seg = SegmentedControl::new(&labels, Some(period_index))
            .label("Usage period")
            .fit()
            .on_pick(|state: &mut AppState, i, _| state.set_usage_days(PERIODS[i].0));
        for i in 0..4 {
            seg = seg.shortcut(i, format!("Ctrl+Shift+{}", i + 1));
        }
        right = right.child(seg.build(kit).key("usage-period"));
    }
    let metric_index = match metric {
        Metric::Cost => 0,
        Metric::Tokens => 1,
        Metric::Limits => 2,
    };
    right = right.child(
        SegmentedControl::new(&["Cost", "Tokens", "Limits"], Some(metric_index))
            .label("Usage metric")
            .fit()
            .shortcut(0, "C")
            .shortcut(1, "T")
            .shortcut(2, "L")
            .on_pick(|state: &mut AppState, i, _| {
                state.set_usage_metric([Metric::Cost, Metric::Tokens, Metric::Limits][i]);
            })
            .build(kit)
            .key("usage-metric"),
    );
    let refreshing = state.usage_page.loading;
    let refresh_label = if metric == Metric::Limits {
        "Refresh limits"
    } else {
        "Refresh usage"
    };
    right = right
        .child(
            icon_button(&icons::REFRESH, refresh_label, kit, |state| {
                state.refresh_usage()
            })
            .opacity(if refreshing { 0.5 } else { 1.0 })
            .key("usage-refresh"),
        )
        .child(
            icon_button(&icons::SLIDERS, "Model prices", kit, |state| {
                state.open_usage_prices()
            })
            .key("usage-prices"),
        )
        .child(
            icon_button(&icons::CLOSE, "Close usage", kit, |state| {
                state.close_usage()
            })
            .key("usage-close"),
        );
    row()
        .w_full()
        .h(48.0)
        .pl(20.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(left.grow(1.0).shrink().min_w(0.0))
        .child(right)
}

fn provider_menu_items() -> rune::PopupMenu {
    let items: Vec<(String, String)> =
        std::iter::once(("all".to_owned(), "All providers".to_owned()))
            .chain(
                Provider::ALL
                    .into_iter()
                    .map(|p| (p.key().to_owned(), p.label().to_owned())),
            )
            .collect();
    rune::PopupMenu::picker(items, "")
}

fn icon_button(
    i: &'static rune::Icon,
    label: &'static str,
    kit: &Kit,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| f(state))
        .child(rune::icon(i, 15.0).color(kit.c.icon_muted))
}

fn section_title(t: &str, kit: &Kit) -> El {
    text(t).font(kit.ty.ui_medium).color(kit.c.text_base)
}

fn overview(state: &AppState, s: &Summary, metric: Metric, kit: &Kit) -> El {
    let hidden = state.settings.usage_page.hidden_providers.clone();
    let v = View::new(s, &hidden, None);
    let cost = metric == Metric::Cost;
    let dim = if state.usage_page.loading { 0.4 } else { 1.0 };
    let mut page = col().w_full().gap(24.0).opacity(dim);
    for m in &v.messages {
        page = page.child(
            text(m.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    // Headline: the total, sessions, then each provider.
    let big = if cost {
        usd(v.cost_usd)
    } else {
        tokens(v.total_tokens as f64)
    };
    let mut sub = row().gap(6.0).center_y().child(
        text(format!(
            "{}{}",
            plural(v.sessions, "session", "sessions"),
            if cost { " · API estimate" } else { "" }
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted),
    );
    if cost && v.unpriced_share > 0.0 {
        sub = sub.child(
            el().role("img")
                .label("Unpriced usage details")
                .help(format!(
                    "API estimate excludes {} unpriced records.",
                    percent(v.unpriced_share)
                ))
                .child(rune::icon(&icons::INFO, 13.0).color(kit.c.icon_faint)),
        );
    }
    let mut left = col().w(288.0).gap(20.0).child(
        col()
            .gap(4.0)
            .child(text(big).font(big_font(kit)).color(kit.c.text_base))
            .child(sub),
    );
    let mut providers = v.providers.clone();
    if !cost {
        providers.sort_by_key(|p| std::cmp::Reverse(p.total_tokens));
    }
    for p in providers
        .iter()
        .filter(|p| p.total_tokens > 0 || p.cost_usd > 0.0)
    {
        let Some(pv) = p.provider else { continue };
        let value = if cost {
            usd(p.cost_usd)
        } else {
            tokens(p.total_tokens as f64)
        };
        let detail = if cost {
            format!(
                "{} of cost · {} {}",
                percent(p.cost_share),
                tokens(p.total_tokens as f64),
                if p.total_tokens == 1 {
                    "token"
                } else {
                    "tokens"
                }
            )
        } else {
            format!("{} of tokens · {}", percent(p.token_share), usd(p.cost_usd))
        };
        left = left.child(
            col()
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            el().size(8.0, 8.0)
                                .radius(4.0)
                                .fill(provider_color(pv, kit)),
                        )
                        .child(logo(pv, 16.0, kit))
                        .child(
                            text(pv.label())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(plural(p.sessions, "session", "sessions"))
                                .font(kit.ty.caption())
                                .color(kit.c.text_faint),
                        )
                        .child(el().grow(1.0))
                        .child(text(value).font(kit.ty.small_medium).color(kit.c.text_base)),
                )
                .child(text(detail).font(kit.ty.caption()).color(kit.c.text_muted)),
        );
    }
    let hourly = s.window.as_ref().is_some_and(|w| w.hourly);
    let title = match (hourly, cost) {
        (true, false) => "Hourly processed tokens",
        (true, true) => "Hourly cost",
        (false, false) => "Daily processed tokens",
        (false, true) => "Daily cost",
    };
    let right = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(12.0)
        .child(section_title(title, kit))
        .child(chart(state, &v, cost, hourly, kit));
    page = page.child(row().w_full().gap(32.0).child(left).child(right));

    // Totals.
    let stat = |label: &str, value: String| {
        col()
            .gap(2.0)
            .grow(1.0)
            .child(
                text(label.to_owned())
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted),
            )
            .child(text(value).font(kit.ty.ui_medium).color(kit.c.text_base))
    };
    page = page.child(
        col().gap(12.0).child(section_title("Totals", kit)).child(
            row()
                .w_full()
                .gap(16.0)
                .child(stat("Processed tokens", tokens(v.total_tokens as f64)))
                .child(stat("Cached input", tokens(v.totals.cached_input as f64)))
                .child(stat(
                    "Uncached input",
                    tokens(v.totals.uncached_input as f64),
                ))
                .child(stat("Output", tokens(v.totals.output as f64)))
                .child(stat("Cache savings", usd(v.cache_savings_usd))),
        ),
    );

    // Share bars.
    if v.total_tokens > 0 {
        let mut bars = row().w_full().gap(32.0);
        if cost {
            let c = v.category_cost;
            let mut segs = vec![
                ("Input", c[0], 0.60),
                ("Cache read", c[1], 0.30),
                ("Cache write", c[2], 0.72),
                ("Output", c[3], 1.0),
            ];
            if c[4] >= 0.005 {
                segs.push(("Other", c[4], 0.44));
            }
            bars = bars.child(share_bar("Cost by type", None, &segs, true, kit));
            if v.speed_cost[1] + v.speed_cost[2] > 0.0 {
                bars = bars.child(share_bar(
                    "Cost by speed",
                    Some(format!("Premium {}", usd(v.speed_cost[3]))),
                    &[
                        ("Standard", v.speed_cost[0], 0.34),
                        ("Fast", v.speed_cost[1], 0.66),
                        ("Ultrafast", v.speed_cost[2], 1.0),
                    ],
                    true,
                    kit,
                ));
            }
        } else {
            let t = v.totals;
            bars = bars.child(share_bar(
                "Tokens by type",
                None,
                &[
                    ("Input", t.uncached_input as f64, 0.60),
                    ("Cache read", t.cached_input as f64, 0.30),
                    ("Cache write", t.cache_creation as f64, 0.72),
                    ("Output", t.output as f64, 1.0),
                ],
                false,
                kit,
            ));
        }
        page = page.child(bars);
    }

    // Breakdown.
    let time_label = if hourly { "Hour" } else { "Day" };
    page = page.child(
        col()
            .w_full()
            .gap(12.0)
            .child(
                row()
                    .gap(12.0)
                    .center_y()
                    .child(section_title("Breakdown", kit))
                    .child(
                        SegmentedControl::new(
                            &["Model", time_label],
                            Some(usize::from(state.usage_page.breakdown_time)),
                        )
                        .label("Usage breakdown")
                        .fit()
                        .on_pick(|state: &mut AppState, i, _| {
                            state.usage_page.breakdown_time = i == 1
                        })
                        .build(kit)
                        .key("usage-breakdown"),
                    ),
            )
            .child(if state.usage_page.breakdown_time {
                time_table(&v, hourly, kit)
            } else {
                model_table(&v, cost, kit)
            }),
    );
    page
}

/// Mixes the foreground into the background (T3's monochrome segment colours).
fn mix(kit: &Kit, amount: f32) -> Color {
    let (a, b) = (kit.c.text_base, kit.c.bg_base);
    let lerp = |x: f32, y: f32| y + (x - y) * amount;
    Color {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: 1.0,
    }
}

fn share_bar(
    title: &str,
    aside: Option<String>,
    segs: &[(&str, f64, f32)],
    money: bool,
    kit: &Kit,
) -> El {
    let fmt = |v: f64| if money { usd(v) } else { tokens(v) };
    let total: f64 = segs.iter().map(|s| s.1.max(0.0)).sum();
    let mut head = row()
        .w_full()
        .center_y()
        .child(
            text(title.to_owned())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(el().grow(1.0));
    if let Some(a) = aside {
        head = head.child(text(a).font(kit.ty.small).color(kit.c.text_base));
    }
    let mut out = col().grow(1.0).shrink().min_w(0.0).gap(8.0).child(head);
    if total > 0.0 {
        let shown: Vec<_> = segs.iter().filter(|s| s.1 > 0.0).collect();
        let mut bar = row().w_full().h(8.0).gap(2.0);
        for (i, (label, value, amount)) in shown.iter().enumerate() {
            let first = i == 0;
            let last = i + 1 == shown.len();
            bar = bar.child(
                el().grow(*value as f32)
                    .min_w(4.0)
                    .h(8.0)
                    .radius(if first || last { 4.0 } else { 0.0 })
                    .fill(mix(kit, *amount))
                    .help(format!(
                        "{label} · {} · {}",
                        fmt(*value),
                        percent(*value / total)
                    )),
            );
        }
        out = out.child(bar);
        let mut legend = row().gap(16.0).flex_wrap();
        for (label, value, amount) in segs.iter().filter(|s| s.1 > 0.0) {
            legend = legend.child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(el().size(8.0, 8.0).radius(2.0).fill(mix(kit, *amount)))
                    .child(
                        text((*label).to_owned())
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted),
                    )
                    .child(
                        text(fmt(*value))
                            .font(kit.ty.caption())
                            .color(kit.c.text_base),
                    ),
            );
        }
        out = out.child(legend);
    }
    out
}

/// T3's `niceScale`: up to 4 steps from 0 to a round maximum.
fn nice_scale(peak: f64, min_step: f64) -> (f64, Vec<f64>) {
    if peak <= 0.0 {
        return (0.0, vec![0.0]);
    }
    let raw = peak / 4.0;
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    let step = ((if n > 5.0 {
        10.0
    } else if n > 2.0 {
        5.0
    } else if n > 1.0 {
        2.0
    } else {
        1.0
    }) * mag)
        .max(min_step);
    let max = (peak / step).ceil() * step;
    let ticks = (0..=((max / step).round() as usize))
        .map(|i| i as f64 * step)
        .collect();
    (max, ticks)
}

/// Monotone cubic through the points (T3's chart curve).
fn monotone(points: &[[f32; 2]]) -> rune::shape::Path {
    let mut path = rune::shape::Path::new();
    let n = points.len();
    if n == 0 {
        return path;
    }
    path = path.move_to(points[0]);
    if n == 1 {
        return path;
    }
    let slopes: Vec<f32> = points
        .windows(2)
        .map(|w| {
            let dx = w[1][0] - w[0][0];
            if dx == 0.0 {
                0.0
            } else {
                (w[1][1] - w[0][1]) / dx
            }
        })
        .collect();
    let mut tangents = vec![0.0f32; n];
    tangents[0] = slopes[0];
    tangents[n - 1] = slopes[n - 2];
    for i in 1..n - 1 {
        let (a, b) = (slopes[i - 1], slopes[i]);
        tangents[i] = if a * b <= 0.0 { 0.0 } else { (a + b) / 2.0 };
    }
    for i in 0..n - 1 {
        if slopes[i] == 0.0 {
            tangents[i] = 0.0;
            tangents[i + 1] = 0.0;
            continue;
        }
        let (a, b) = (tangents[i] / slopes[i], tangents[i + 1] / slopes[i]);
        let h = a * a + b * b;
        if h > 9.0 {
            let t = 3.0 / h.sqrt();
            tangents[i] = t * a * slopes[i];
            tangents[i + 1] = t * b * slopes[i];
        }
    }
    for i in 0..n - 1 {
        let (p0, p1) = (points[i], points[i + 1]);
        let dx = (p1[0] - p0[0]) / 3.0;
        path = path.cubic_to(
            [p0[0] + dx, p0[1] + tangents[i] * dx],
            [p1[0] - dx, p1[1] - tangents[i + 1] * dx],
            p1,
        );
    }
    path
}

const CHART_H: f32 = 224.0;

fn chart(state: &AppState, v: &View, cost: bool, hourly: bool, kit: &Kit) -> El {
    let periods = &v.periods;
    let n = periods.len();
    let mut series: Vec<(Provider, Vec<f64>)> = Provider::ALL
        .into_iter()
        .filter(|p| {
            v.providers
                .iter()
                .any(|r| r.provider == Some(*p) && (r.total_tokens > 0 || r.cost_usd > 0.0))
        })
        .map(|p| {
            let values = periods
                .iter()
                .map(|r| {
                    r.by_provider
                        .get(&p)
                        .map_or(0.0, |(c, t)| if cost { *c } else { *t as f64 })
                })
                .collect();
            (p, values)
        })
        .collect();
    series.sort_by(|a, b| {
        let sum = |s: &[f64]| s.iter().sum::<f64>();
        sum(&b.1).total_cmp(&sum(&a.1))
    });
    let peak = series
        .iter()
        .flat_map(|(_, s)| s.iter().copied())
        .fold(0.0f64, f64::max);
    let (max, ticks) = nice_scale(peak, if cost { 0.01 } else { 1.0 });
    let fmt = move |x: f64| {
        if x == 0.0 {
            "0".to_owned()
        } else if cost {
            usd(x)
        } else {
            tokens(x)
        }
    };
    let grid = kit.c.border_muted;
    let colors: Vec<Color> = series
        .iter()
        .map(|(p, _)| provider_color(*p, kit))
        .collect();
    let hover = state.usage_page.hover.filter(|i| *i < n);
    let data = series.clone();
    let tick_values = ticks.clone();
    let line_color = kit.c.text_faint;
    let canvas = rune::canvas_with(move |[w, h], _| {
        let top = 8.0;
        let y = |val: f64| {
            if max <= 0.0 {
                h
            } else {
                h - (val / max) as f32 * (h - top)
            }
        };
        let x = |i: usize| {
            if n < 2 {
                0.0
            } else {
                i as f32 * w / (n - 1) as f32
            }
        };
        let mut shape = rune::shape::Shape::new();
        for t in &tick_values {
            let yy = y(*t).min(h - 0.5);
            shape = shape.rect([0.0, yy, w, 1.0], grid);
        }
        for ((_, values), color) in data.iter().zip(&colors) {
            let pts: Vec<[f32; 2]> = values
                .iter()
                .enumerate()
                .map(|(i, v)| [x(i), y(*v)])
                .collect();
            if pts.len() >= 2 {
                let curve = monotone(&pts);
                let area = monotone(&pts)
                    .line_to([pts[pts.len() - 1][0], h])
                    .line_to([pts[0][0], h])
                    .close();
                shape = shape.fill_path(&area, color.alpha(0.12));
                shape = shape.stroke_path(&curve, 2.0, rune::shape::LineCap::Round, *color);
            }
        }
        if let Some(i) = hover {
            shape = shape.rect([x(i) - 0.5, 0.0, 1.0, h], line_color);
        }
        shape
    })
    .key("usage-chart")
    .grow(1.0)
    .h(CHART_H)
    .on_pointer_move_local(
        move |state: &mut AppState, p: rune::PointerEvent, _tx: &mut Tx| {
            if n > 0 && p.w > 0.0 {
                let i =
                    ((p.x / p.w).clamp(0.0, 1.0) * (n.saturating_sub(1)) as f32).round() as usize;
                state.usage_page.hover = Some(i);
            }
        },
    )
    .on_hover_change(|state: &mut AppState, inside, _tx: &mut Tx| {
        if !inside {
            state.usage_page.hover = None;
        }
    });
    // The y axis's labels, top to bottom.
    let mut axis = col().w(56.0).h(CHART_H).pr(8.0);
    let label_ticks: Vec<f64> = ticks.iter().rev().copied().collect();
    for (i, t) in label_ticks.iter().enumerate() {
        if i > 0 {
            axis = axis.child(el().grow(1.0));
        }
        axis = axis.child(
            row()
                .w_full()
                .justify_end()
                .child(text(fmt(*t)).font(kit.ty.caption()).color(kit.c.text_faint)),
        );
    }
    let label = |i: usize| -> String {
        periods
            .get(i)
            .map_or_else(String::new, |p| match p.period.hour_start {
                Some(t) if hourly => hour_short(t),
                _ => day_short(&p.period.day),
            })
    };
    let mut xs = row().w_full().pl(56.0);
    if n > 0 {
        xs = xs
            .child(
                text(label(0).to_uppercase())
                    .font(kit.ty.caption())
                    .color(kit.c.text_faint),
            )
            .child(el().grow(1.0))
            .child(
                text(label(n / 2).to_uppercase())
                    .font(kit.ty.caption())
                    .color(kit.c.text_faint),
            )
            .child(el().grow(1.0))
            .child(
                text(label(n - 1).to_uppercase())
                    .font(kit.ty.caption())
                    .color(kit.c.text_faint),
            );
    }
    let mut out = col()
        .w_full()
        .gap(6.0)
        .child(row().w_full().child(axis).child(canvas))
        .child(xs);
    // The hovered period's values.
    if let Some(i) = hover
        && let Some(p) = periods.get(i)
    {
        let head = match p.period.hour_start {
            Some(t) => date_time_short(t),
            None => day_short(&p.period.day),
        };
        let mut tip = col()
            .gap(4.0)
            .padding(10.0)
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted)
            .fill(kit.c.layer_02)
            .child(text(head).font(kit.ty.caption()).color(kit.c.text_muted));
        let mut total = 0.0;
        for (prov, values) in &series {
            let val = values.get(i).copied().unwrap_or(0.0);
            total += val;
            tip = tip.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(logo(*prov, 12.0, kit))
                    .child(
                        text(prov.label())
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted),
                    )
                    .child(el().grow(1.0))
                    .child(text(fmt(val)).font(kit.ty.caption()).color(kit.c.text_base)),
            );
        }
        tip = tip.child(
            row()
                .gap(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                .pt(4.0)
                .child(text("Total").font(kit.ty.caption()).color(kit.c.text_muted))
                .child(el().grow(1.0))
                .child(
                    text(fmt(total))
                        .font(kit.ty.caption())
                        .color(kit.c.text_base),
                ),
        );
        out = out.child(tip.w(220.0).key("usage-chart-tip"));
    }
    out
}

fn cell(t: String, kit: &Kit, right: bool, w: Option<f32>) -> El {
    let mut c = row().px(8.0).py(6.0).center_y();
    c = match w {
        Some(w) => c.w(w),
        None => c.grow(1.0).shrink().min_w(0.0),
    };
    if right {
        c = c.justify_end();
    }
    c.child(text(t).font(kit.ty.small).color(kit.c.text_base))
}

fn head_cell(t: &str, kit: &Kit, right: bool, w: Option<f32>) -> El {
    let mut c = row().px(8.0).py(6.0).center_y();
    c = match w {
        Some(w) => c.w(w),
        None => c.grow(1.0).shrink().min_w(0.0),
    };
    if right {
        c = c.justify_end();
    }
    c.child(
        text(t.to_owned())
            .font(kit.ty.caption())
            .color(kit.c.text_muted),
    )
}

fn model_table(v: &View, cost: bool, kit: &Kit) -> El {
    let mut rows: Vec<&ModelRow> = v.models.iter().collect();
    if !cost {
        rows.sort_by(|a, b| {
            b.total_tokens
                .cmp(&a.total_tokens)
                .then(b.cost_usd.total_cmp(&a.cost_usd))
        });
    }
    let value = |m: &ModelRow| {
        if cost {
            m.cost_usd
        } else {
            m.total_tokens as f64
        }
    };
    let peak = rows.iter().map(|m| value(m)).fold(0.0, f64::max);
    let mut table = col().w_full().child(
        row()
            .w_full()
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
            .child(head_cell("#", kit, false, Some(40.0)))
            .child(head_cell("Model", kit, false, None))
            .child(head_cell("Cost", kit, true, Some(110.0)))
            .child(head_cell("Share", kit, true, Some(80.0)))
            .child(head_cell("Tokens", kit, true, Some(90.0))),
    );
    if rows.is_empty() {
        return table.child(muted_center("No activity in this window.".into(), kit));
    }
    for (i, m) in rows.iter().enumerate() {
        let Some(p) = m.provider else { continue };
        let unknown = m.cost_unknown();
        let share = if cost { m.cost_share } else { m.token_share };
        let frac = if peak > 0.0 {
            (value(m) / peak) as f32
        } else {
            0.0
        };
        let (mp, mm) = (p, m.model.clone());
        table = table.child(
            row()
                .key(format!("usage-model-{}-{}", p.key(), m.model))
                .role("button")
                .label(m.model.clone())
                .focusable(true)
                .w_full()
                .hover(kit.c.hover)
                .radius(kit.radius.sm)
                .on_press(move |state: &mut AppState| {
                    state.usage_page.model = Some((mp, mm.clone()));
                })
                .child(cell((i + 1).to_string(), kit, false, Some(40.0)))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .gap(4.0)
                        .child(
                            row().gap(6.0).center_y().child(logo(p, 14.0, kit)).child(
                                text(m.model.clone())
                                    .font(kit.ty.small)
                                    .color(kit.c.text_base),
                            ),
                        )
                        .child(
                            row().w(192.0).h(2.0).child(
                                el().h(2.0)
                                    .w((frac * 192.0).max(8.0))
                                    .fill(if value(m) > 0.0 {
                                        provider_color(p, kit)
                                    } else {
                                        kit.c.border_muted
                                    }),
                            ),
                        ),
                )
                .child(if unknown {
                    row()
                        .w(110.0)
                        .px(8.0)
                        .justify_end()
                        .child(text("Unpriced").font(kit.ty.small).color(kit.c.text_muted))
                } else {
                    cell(usd(m.cost_usd), kit, true, Some(110.0))
                })
                .child(cell(
                    if cost && unknown {
                        String::new()
                    } else {
                        percent(share)
                    },
                    kit,
                    true,
                    Some(80.0),
                ))
                .child(cell(tokens(m.total_tokens as f64), kit, true, Some(90.0))),
        );
    }
    table
}

fn time_table(v: &View, hourly: bool, kit: &Kit) -> El {
    let active: Vec<Provider> = Provider::ALL
        .into_iter()
        .filter(|p| {
            v.providers
                .iter()
                .any(|r| r.provider == Some(*p) && (r.total_tokens > 0 || r.cost_usd > 0.0))
        })
        .collect();
    let mut head = row()
        .w_full()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(head_cell(
            if hourly { "Hour" } else { "Day" },
            kit,
            false,
            None,
        ));
    for p in &active {
        head = head.child(head_cell(p.label(), kit, true, Some(110.0)));
    }
    head = head
        .child(head_cell("Total", kit, true, Some(100.0)))
        .child(head_cell("Tokens", kit, true, Some(90.0)));
    let mut table = col().w_full().child(head);
    if v.total_tokens == 0 && v.cost_usd == 0.0 {
        return table.child(muted_center("No activity in this window.".into(), kit));
    }
    for p in v.periods.iter().rev() {
        let label = match p.period.hour_start {
            Some(t) if hourly => hour_short(t),
            _ => day_short(&p.period.day),
        };
        let mut r = row()
            .w_full()
            .hover(kit.c.hover)
            .child(cell(label, kit, false, None));
        for prov in &active {
            r = r.child(cell(
                usd(p.by_provider.get(prov).map_or(0.0, |x| x.0)),
                kit,
                true,
                Some(110.0),
            ));
        }
        r = r
            .child(cell(usd(p.cost_usd), kit, true, Some(100.0)))
            .child(cell(tokens(p.total_tokens as f64), kit, true, Some(90.0)));
        table = table.child(r);
    }
    table
        .key("usage-breakdown-time")
        .role("table")
        .label("Usage breakdown by time")
}

// ---- Limits ----

fn pace(w: &LimitWindow, now: i64) -> Option<(&'static rune::Icon, &'static str)> {
    let elapsed = w.elapsed(now)?;
    let gap = w.used_percent - elapsed * 100.0;
    Some(if gap > 5.0 {
        (
            &icons::TRENDING_UP,
            "Ahead of pace: spending faster than the window elapses",
        )
    } else if gap < -5.0 {
        (
            &icons::TRENDING_DOWN,
            "Under pace: headroom left for the rest of the window",
        )
    } else {
        (&icons::GAUGE, "On pace with the window")
    })
}

/// One window's bar: what is left, with a tick where even spending would be.
pub(crate) fn window_bar(w: &LimitWindow, color: Color, now: i64, height: f32, kit: &Kit) -> El {
    let left = w.remaining() as f32 / 100.0;
    let pace_left = w.elapsed(now).map(|e| (1.0 - e) as f32);
    let track = kit.c.layer_02;
    let tick = kit.c.text_base;
    rune::canvas_with(move |[cw, h], _| {
        let mut s = rune::shape::Shape::new()
            .rounded_rect([0.0, 0.0, cw, h], 4.0, track)
            .rounded_rect([0.0, 0.0, cw * left, h], 4.0, color.alpha(0.35));
        if let Some(p) = pace_left
            && cw >= 6.0
        {
            let x = (cw * p).clamp(1.0, cw - 1.0);
            s = s
                .rect([x - 2.5, 0.0, 5.0, h], track)
                .rect([x - 1.0, 0.0, 2.0, h], tick);
        }
        s
    })
    .w_full()
    .h(height)
}

fn limits_view(state: &AppState, kit: &Kit) -> El {
    let limits = state.ochre.usage_limits();
    let now = if state.usage_page.limits_now > 0 {
        state.usage_page.limits_now
    } else {
        chrono::Utc::now().timestamp_millis()
    };
    let hidden = &state.settings.usage_page.hidden_providers;
    let mut out = col().w_full().gap(32.0);
    let mut notices = vec![];
    let mut links: Vec<(String, String, String)> = vec![];
    let mut any = false;
    for (p, l) in limits.iter().filter(|(p, _)| !hidden.contains(p)) {
        // T3 says nothing of an account without limits unless the provider said why.
        let silent = matches!(
            l.unavailable,
            Some((ochre_engine::usage::limits::Unavailable::Unsupported, None))
        ) || (l.external_usage.is_some()
            && matches!(
                l.unavailable,
                Some((ochre_engine::usage::limits::Unavailable::Unsupported, _))
            ));
        if let Some(n) = l.notice().filter(|_| !silent) {
            notices.push(format!("{}: {n}", p.label()));
        }
        if let Some((label, url)) = &l.external_usage {
            links.push((label.clone(), url.clone(), p.label().to_owned()));
        }
        if l.windows.is_empty() {
            continue;
        }
        any = true;
        out = out.child(provider_limits(
            *p,
            l,
            now,
            state.usage_page.reveal_email,
            kit,
        ));
    }
    for (label, url, provider) in links {
        any = true;
        let open = url.clone();
        out = out.child(
            row()
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .center_y()
                .radius(kit.radius.lg)
                .border(1.0, kit.c.border_muted)
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(label).font(kit.ty.small_medium).color(kit.c.text_base))
                        .child(
                            text(provider)
                                .font(kit.ty.caption())
                                .color(kit.c.text_muted),
                        )
                        .child(
                            text("View usage in ChatGPT with your connected account.")
                                .font(kit.ty.caption())
                                .color(kit.c.text_muted),
                        ),
                )
                .child(
                    Button::new("Manage usage")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                            let _ = tx.open_url(&open);
                        })
                        .build(kit),
                ),
        );
    }
    if !notices.is_empty() {
        let mut alert = col()
            .w_full()
            .padding(12.0)
            .gap(4.0)
            .radius(kit.radius.lg)
            .border(1.0, kit.c.warning.fg.alpha(0.4))
            .fill(kit.c.warning.fg.alpha(0.06));
        for n in &notices {
            alert = alert.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(rune::icon(&icons::ALERT, 13.0).color(kit.c.warning.fg))
                    .child(
                        text(n.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_base)
                            .wrap(),
                    ),
            );
        }
        out = out.child(alert);
    }
    if !any && notices.is_empty() {
        let allowed = state.settings.usage_access.values().any(|v| v == "allowed");
        return muted_center(
            if allowed {
                "No provider on the selected environments reports subscription limits.".into()
            } else {
                "Allow usage access to show this agent's limits.".into()
            },
            kit,
        );
    }
    out
}

/// An email shown as its first letter and domain's until revealed.
fn redact(email: &str) -> String {
    match email.split_once('@') {
        Some((user, domain)) => format!(
            "{}•••@{}",
            user.chars().next().unwrap_or('•'),
            domain
                .chars()
                .next()
                .map_or_else(String::new, |c| format!("{c}•••"))
        ),
        None => "•••".into(),
    }
}

fn provider_limits(p: Provider, l: &Limits, now: i64, reveal: bool, kit: &Kit) -> El {
    let color = provider_color(p, kit);
    let mut head = row().gap(8.0).center_y().child(logo(p, 18.0, kit)).child(
        text(p.label())
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base),
    );
    if let Some(email) = &l.email {
        let shown = if reveal { email.clone() } else { redact(email) };
        let tip = if reveal {
            "Click to hide email"
        } else {
            "Click to reveal email"
        };
        head = head.child(
            row()
                .key(format!("usage-email-{}", p.key()))
                .role("button")
                .label("Toggle account email visibility")
                .help(tip)
                .focusable(true)
                .on_press(|state: &mut AppState| {
                    state.usage_page.reveal_email = !state.usage_page.reveal_email;
                })
                .child(text(shown).font(kit.ty.small).color(kit.c.text_muted)),
        );
    }
    if let Some(plan) = &l.plan {
        head = head.child(
            text(format!("· {plan}"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    let mut section = col().w_full().gap(12.0).child(head);
    for w in &l.windows {
        let mut big = row()
            .gap(6.0)
            .center_y()
            .child(
                text(format!("{}%", w.remaining()))
                    .font(big_font(kit))
                    .color(kit.c.text_base),
            )
            .child(text("left").font(kit.ty.small).color(kit.c.text_muted));
        if let Some((i, tip)) = pace(w, now) {
            big = big.child(
                el().role("img")
                    .label(tip)
                    .help(tip)
                    .child(rune::icon(i, 14.0).color(kit.c.icon_muted)),
            );
        }
        let resets = ochre_engine::usage::limits::resets_in(w, now).unwrap_or_default();
        let elapsed = w.elapsed(now).map(|e| ((1.0 - e) * 100.0).round() as i64);
        let mut tip = format!("{}% left", w.remaining());
        if let Some(t) = elapsed {
            tip.push_str(&format!(" · {t}% of the window left"));
        }
        let mut right = col().grow(1.0).shrink().min_w(0.0).gap(6.0).child(
            el().w_full()
                .help(format!("{tip}\nThe line is where even spending would be."))
                .child(window_bar(w, color, now, 24.0, kit)),
        );
        let mut meta = row().gap(8.0);
        if !resets.is_empty() {
            meta = meta.child(text(resets).font(kit.ty.caption()).color(kit.c.text_muted));
        }
        if l.zero_spend_cap && w.id == "monthly_spend" {
            meta = meta.child(
                text("$0 cap")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted),
            );
        }
        right = right.child(meta);
        section = section.child(
            row()
                .key(format!("usage-limit-{}-{}", p.key(), w.id))
                .w_full()
                .padding(16.0)
                .gap(16.0)
                .radius(kit.radius.lg)
                .border(1.0, kit.c.border_muted)
                .child(
                    col()
                        .w(176.0)
                        .gap(4.0)
                        .child(
                            text(w.label.clone())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(big),
                )
                .child(right),
        );
    }
    section
}

// ---- Consent ----

fn access_question(state: &AppState, kit: &Kit) -> El {
    let requests = state.usage_access_requests();
    let mut list = col().w_full().gap(8.0);
    for (p, _) in &requests {
        let on = state.usage_page.access.get(p).copied().unwrap_or(true);
        let pv = *p;
        list = list.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(logo(*p, 18.0, kit))
                .child(
                    col()
                        .grow(1.0)
                        .child(
                            text(p.label())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(p.reads())
                                .font(kit.ty.caption())
                                .color(kit.c.text_muted),
                        ),
                )
                .child(
                    Switch::new(on)
                        .label(p.label())
                        .hide_label()
                        .on_toggle(move |state: &mut AppState| {
                            let v = state.usage_page.access.get(&pv).copied().unwrap_or(true);
                            state.usage_page.access.insert(pv, !v);
                        })
                        .build(kit)
                        .key(format!("usage-access-{}", p.key())),
                ),
        );
    }
    let all_off = requests
        .iter()
        .all(|(p, _)| !state.usage_page.access.get(p).copied().unwrap_or(true));
    let mut allow = Button::new("Allow").control_size(ControlSize::Small);
    if !all_off {
        allow = allow.on_press(|state: &mut AppState| state.answer_usage_access(true));
    }
    col().w_full().py(48.0).center().child(
        col()
            .w(384.0)
            .gap(16.0)
            .child(
                text("Show agent usage?")
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text("Ochre reads these from each agent, system-wide. Pick which agents to allow.")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
            )
            .child(list)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new("Don't allow")
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Outline)
                            .on_press(|state: &mut AppState| state.answer_usage_access(false))
                            .build(kit)
                            .key("usage-access-deny"),
                    )
                    .child({
                        let b = allow.build(kit).key("usage-access-allow");
                        if all_off { b.opacity(0.5) } else { b }
                    }),
            ),
    )
}

// ---- Dialogs ----

fn model_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some((p, model)) = state.usage_page.model.clone() else {
        return;
    };
    let Some(summary) = &state.usage_page.summary else {
        return;
    };
    if state.usage_metric() == Metric::Limits {
        return;
    }
    let all = View::new(summary, &state.settings.usage_page.hidden_providers, None);
    let Some(m) = all
        .models
        .iter()
        .find(|m| m.provider == Some(p) && m.model == model)
        .cloned()
    else {
        return;
    };
    let only = View::new(summary, &[], Some((p, &model)));
    let unknown = m.cost_unknown();
    let cost_tab = state.usage_metric() == Metric::Cost && !unknown;
    let priced_tokens = m.total_tokens.saturating_sub(m.unpriced_tokens);
    let input = m.tokens.uncached_input + m.tokens.cached_input + m.tokens.cache_creation;
    let stats: Vec<(&str, String)> = [
        Some((
            "Cost",
            if unknown {
                "Unpriced".into()
            } else {
                usd(m.cost_usd)
            },
        )),
        Some(("Tokens", tokens(m.total_tokens as f64))),
        (!unknown && priced_tokens > 0).then(|| {
            (
                "Per 1M tokens",
                usd(m.cost_usd / priced_tokens as f64 * 1e6),
            )
        }),
        (input > 0).then(|| {
            (
                "Cache hit",
                percent(m.tokens.cached_input as f64 / input as f64),
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut grid = row().w_full().gap(16.0);
    for (label, value) in stats {
        grid = grid.child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text(label).font(kit.ty.caption()).color(kit.c.text_muted))
                .child(text(value).font(big_font(kit)).color(kit.c.text_base)),
        );
    }
    let hourly = summary.window.as_ref().is_some_and(|w| w.hourly);
    let mut body = col()
        .w_full()
        .padding(16.0)
        .gap(20.0)
        .child(grid)
        .child(chart(state, &only, cost_tab, hourly, kit));
    let mut bars = row().w_full().gap(24.0);
    if !unknown {
        let c = only.category_cost;
        bars = bars.child(share_bar(
            "Cost by type",
            None,
            &[
                ("Input", c[0], 0.60),
                ("Cache read", c[1], 0.30),
                ("Cache write", c[2], 0.72),
                ("Output", c[3], 1.0),
                ("Other", if c[4] >= 0.005 { c[4] } else { 0.0 }, 0.44),
            ],
            true,
            kit,
        ));
    }
    let t = m.tokens;
    bars = bars.child(share_bar(
        "Tokens by type",
        None,
        &[
            ("Input", t.uncached_input as f64, 0.60),
            ("Cache read", t.cached_input as f64, 0.30),
            ("Cache write", t.cache_creation as f64, 0.72),
            ("Output", t.output as f64, 1.0),
        ],
        false,
        kit,
    ));
    body = body.child(bars);
    if m.unpriced_tokens > 0 {
        let prefill = model.clone();
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!(
                        "{} {}",
                        tokens(m.unpriced_tokens as f64),
                        if m.unpriced_tokens == 1 {
                            "token has no known price"
                        } else {
                            "tokens have no known price"
                        }
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Set price")
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| {
                            state.usage_page.model = None;
                            state.open_usage_prices();
                            if let Some(e) = state.usage_page.prices.as_mut() {
                                e.rows.push(PriceRow {
                                    model: crate::app::seeded_edit(Some(&prefill)),
                                    ..Default::default()
                                });
                            }
                        })
                        .build(kit)
                        .key("usage-set-price"),
                ),
        );
    }
    let description = if unknown {
        p.label().to_owned()
    } else {
        format!("{} · {} of cost", p.label(), percent(m.cost_share))
    };
    Dialog::new("usage-model", model)
        .description(description)
        .width(768.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.usage_page.model = None)
        .child(body)
        .build(kit, overlays);
}

const PRICE_FIELDS: [&str; 4] = ["Input", "Output", "Cache read", "Cache write"];

fn prices_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = &state.usage_page.prices else {
        return;
    };
    let mut table = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(6.0)
            .child(head_cell("Model ID", kit, false, Some(180.0)))
            .child(head_cell("Map to", kit, false, Some(150.0)))
            .children(
                PRICE_FIELDS
                    .iter()
                    .map(|f| head_cell(f, kit, false, Some(90.0))),
            )
            .child(
                row().w(32.0).child(
                    icon_button(&icons::PLUS, "Add model price", kit, |state| {
                        if let Some(e) = state.usage_page.prices.as_mut() {
                            e.rows.push(PriceRow::default());
                        }
                    })
                    .key("usage-price-add"),
                ),
            ),
    );
    for (i, r) in editor.rows.iter().enumerate() {
        let input = |edit: &TextEdit, label: String, hint: &'static str, w: f32, slot: usize| {
            TextInput::new(edit)
                .label(label)
                .placeholder(hint)
                .width(Some(w))
                .on_edit(move |state: &mut AppState| {
                    let page = &mut state.usage_page;
                    match page.prices.as_mut().and_then(|e| e.rows.get_mut(i)) {
                        Some(row) => match slot {
                            0 => &mut row.model,
                            1 => &mut row.alias,
                            n => &mut row.prices[n - 2],
                        },
                        None => &mut page.scratch,
                    }
                })
                .build(kit)
        };
        let mut line = row().w_full().gap(6.0).center_y();
        line =
            if r.existing {
                line.child(
                    row().w(180.0).px(8.0).child(
                        text(r.model.text.clone())
                            .font(kit.ty.small)
                            .color(if r.reset {
                                kit.c.text_faint
                            } else {
                                kit.c.text_base
                            }),
                    ),
                )
            } else {
                line.child(input(&r.model, "New model ID".into(), "Model ID", 180.0, 0))
            };
        if r.reset {
            line = line.child(
                row().grow(1.0).px(8.0).child(
                    text("Automatic pricing after saving")
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
            );
        } else {
            line = line.child(input(
                &r.alias,
                format!("Map {} to", r.model.text),
                if r.existing { "None" } else { "Optional" },
                150.0,
                1,
            ));
            if r.alias.text.trim().is_empty() {
                for (f, field) in PRICE_FIELDS.iter().enumerate() {
                    let hint = if f < 2 { "0.00" } else { "Input rate" };
                    line = line.child(input(
                        &r.prices[f],
                        format!("{field} price"),
                        hint,
                        90.0,
                        f + 2,
                    ));
                }
            } else {
                line = line.child(
                    row().grow(1.0).px(8.0).child(
                        text(format!("Counted as {}", r.alias.text.trim()))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    ),
                );
            }
        }
        let label = if !r.existing {
            "Remove row"
        } else if r.reset {
            "Undo reset"
        } else {
            "Reset to automatic"
        };
        let i_ = i;
        line = line.child(
            icon_button(
                if r.existing {
                    &icons::UNDO
                } else {
                    &icons::CLOSE
                },
                label,
                kit,
                move |state| {
                    if let Some(e) = state.usage_page.prices.as_mut()
                        && let Some(row) = e.rows.get_mut(i_)
                    {
                        if row.existing {
                            row.reset = !row.reset;
                        } else {
                            e.rows.remove(i_);
                        }
                    }
                },
            )
            .key(format!("usage-price-action-{i}")),
        );
        table = table.child(line);
    }
    if editor.rows.is_empty() {
        table = table.child(muted_center("No custom prices yet.".into(), kit));
    }
    // Models seen in usage, for the new row being typed (T3's datalist).
    if let Some((ri, r)) = editor
        .rows
        .iter()
        .enumerate()
        .rev()
        .find(|(_, r)| !r.existing)
    {
        let typed = r.model.text.trim().to_lowercase();
        let taken: Vec<&str> = editor.rows.iter().map(|r| r.model.text.trim()).collect();
        let picks: Vec<&String> = editor
            .models
            .iter()
            .filter(|m| !taken.contains(&m.as_str()) && m.to_lowercase().contains(&typed))
            .take(6)
            .collect();
        if !picks.is_empty() {
            let mut chips = row().gap(6.0).flex_wrap().child(
                text("Seen in usage:")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted),
            );
            for m in picks {
                let pick = m.clone();
                chips = chips.child(
                    Button::new(m.clone())
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| {
                            if let Some(row) = state
                                .usage_page
                                .prices
                                .as_mut()
                                .and_then(|e| e.rows.get_mut(ri))
                            {
                                row.model = crate::app::seeded_edit(Some(&pick));
                            }
                        })
                        .build(kit),
                );
            }
            table = table.child(chips);
        }
    }
    let mut body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .child(el().grow(1.0))
                .child(text("USD / million tokens").font(kit.ty.caption()).color(kit.c.text_muted)),
        )
        .child(table)
        .child(
            text("Blank cache rates use the input price. Enter 0 for free tokens. A mapped model’s usage counts as the model it maps to.")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap(),
        );
    if let Some(e) = &editor.error {
        body = body.child(text(e.clone()).font(kit.ty.small).color(kit.c.danger.fg));
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                Button::new("Discard changes")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|state: &mut AppState| state.usage_page.prices = None)
                    .build(kit),
            )
            .child(
                Button::new("Save changes")
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| state.save_usage_prices())
                    .build(kit)
                    .key("usage-price-save"),
            ),
    );
    Dialog::new("usage-prices", "Custom model prices")
        .description("Prices and mappings apply to all past and future usage on the environments you select.")
        .width(900.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.usage_page.prices = None)
        .child(body)
        .build(kit, overlays);
}

/// A price as typed: non-negative, `,` as a decimal point.
fn parse_price(s: &str) -> Result<Option<f64>, String> {
    let t = s.trim().replace(',', ".");
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(Some)
        .ok_or_else(|| "Use non-negative numbers for prices.".to_owned())
}

/// `/usage-limits`'s panel (T3's `ComposerUsageLimits`): the provider's windows as they were
/// when asked.
pub(crate) fn composer_limits(state: &AppState, kit: &Kit) -> Option<El> {
    let (p, at, l) = state.composer_limits.as_ref()?;
    let color = provider_color(*p, kit);
    let account = [Some(p.label().to_owned()), l.plan.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let mut body = col().w_full().gap(6.0);
    match l.notice() {
        Some(n) => body = body.child(text(n).font(kit.ty.small).color(kit.c.text_muted)),
        None => {
            for w in &l.windows {
                body = body.child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            row()
                                .w(144.0)
                                .child(
                                    text(w.label.clone())
                                        .font(kit.ty.small)
                                        .color(kit.c.text_muted),
                                )
                                .child(el().grow(1.0))
                                .child(
                                    text(format!("{}% left", w.remaining()))
                                        .font(kit.ty.small_medium)
                                        .color(kit.c.text_base),
                                ),
                        )
                        .child(
                            el().grow(1.0)
                                .shrink()
                                .min_w(48.0)
                                .child(window_bar(w, color, *at, 12.0, kit)),
                        )
                        .child(
                            row()
                                .w(120.0)
                                .gap(4.0)
                                .center_y()
                                .justify_end()
                                .children(pace(w, *at).map(|(i, tip)| {
                                    el().help(tip)
                                        .child(rune::icon(i, 12.0).color(kit.c.icon_muted))
                                }))
                                .child(
                                    text(
                                        ochre_engine::usage::limits::resets_in(w, *at)
                                            .unwrap_or_default(),
                                    )
                                    .font(kit.ty.caption())
                                    .color(kit.c.text_muted),
                                ),
                        ),
                );
            }
        }
    }
    if let Some((_, url)) = &l.external_usage {
        let open = url.clone();
        body = body.child(
            Button::new("Manage usage")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    let _ = tx.open_url(&open);
                })
                .build(kit),
        );
    }
    Some(
        col()
            .key("composer-usage-limits")
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .radius(kit.radius.lg)
            .border(1.0, kit.c.border_muted)
            .fill(kit.c.layer_01)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(rune::icon(&icons::GAUGE, 14.0).color(kit.c.icon_muted))
                    .child(
                        text("Usage limits")
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    )
                    .child(text(account).font(kit.ty.small).color(kit.c.text_muted))
                    .child(el().grow(1.0))
                    .child(
                        icon_button(&icons::CLOSE, "Dismiss usage limits", kit, |state| {
                            state.composer_limits = None;
                        })
                        .key("composer-usage-limits-dismiss"),
                    ),
            )
            .child(body),
    )
}

impl AppState {
    /// The usage provider of the thread (or new thread) the composer writes to.
    pub(crate) fn composer_usage_provider(&self) -> Option<Provider> {
        let kind = self
            .thread
            .as_ref()
            .map_or(self.draft_provider, |t| t.summary.thread.provider);
        match kind {
            ochre_core::ProviderKind::ClaudeCode => Some(Provider::Claude),
            ochre_core::ProviderKind::OpenCode => Some(Provider::Opencode),
            ochre_core::ProviderKind::Grok => Some(Provider::Grok),
            _ => None,
        }
    }

    pub(crate) fn open_composer_limits(&mut self) {
        let provider = self.composer_usage_provider();
        let found = provider.and_then(|p| self.ochre.usage_limits().remove(&p).map(|l| (p, l)));
        // Allowed but not read yet: read now, then show.
        if found.is_none()
            && let Some(p) = provider
            && self.settings.usage_access.get(p.key()).map(String::as_str) == Some("allowed")
        {
            let ochre = self.ochre.clone();
            self.spawn_message(async move {
                ochre.refresh_usage_limits(true).await;
                Incoming::ComposerLimits
            });
            return;
        }
        self.show_composer_limits(found);
    }

    pub(crate) fn show_composer_limits(&mut self, found: Option<(Provider, Limits)>) {
        match found {
            Some((p, l)) => {
                self.composer_limits = Some((p, chrono::Utc::now().timestamp_millis(), l));
            }
            None => self.toast(
                "Usage limits are unavailable for this provider",
                None,
                false,
                ochre_engine::source_control::Cta::None,
            ),
        }
    }

    /// The limits read for `/usage-limits` came back.
    pub(crate) fn composer_limits_read(&mut self) {
        let found = self
            .composer_usage_provider()
            .and_then(|p| self.ochre.usage_limits().remove(&p).map(|l| (p, l)));
        self.show_composer_limits(found);
    }

    pub(crate) fn usage_metric(&self) -> Metric {
        match self.settings.usage_page.metric.as_str() {
            "cost" => Metric::Cost,
            "tokens" => Metric::Tokens,
            _ => Metric::Limits,
        }
    }

    pub(crate) fn usage_access_requests(&self) -> Vec<(Provider, Vec<String>)> {
        self.ochre.usage_access_requests()
    }

    pub(crate) fn open_usage(&mut self) {
        self.settings_open = false;
        self.usage_page.open = true;
        self.usage_page.limits_now = chrono::Utc::now().timestamp_millis();
        self.load_usage();
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            ochre.refresh_usage_limits(false).await;
            Incoming::Done
        });
    }

    pub(crate) fn close_usage(&mut self) {
        self.usage_page.open = false;
        self.usage_page.model = None;
        self.usage_page.prices = None;
    }

    pub(crate) fn toggle_usage(&mut self) {
        if self.usage_page.open {
            self.close_usage();
        } else {
            self.open_usage();
        }
    }

    /// Asks for the current window; the shown one stays (dimmed) until it answers.
    pub(crate) fn load_usage(&mut self) {
        if !self.usage_access_requests().is_empty() {
            return;
        }
        let now = chrono::Utc::now().timestamp_millis();
        let days = self.settings.usage_page.window_days;
        let window = if days <= 1 {
            Window::past_day(now)
        } else {
            Window::days(days, now)
        };
        self.usage_page.seq += 1;
        self.usage_page.loading = true;
        let (ochre, seq) = (self.ochre.clone(), self.usage_page.seq);
        self.spawn_message(async move {
            Incoming::Usage {
                seq,
                result: ochre.usage_summary(window).await.map_err(|e| e.to_string()),
            }
        });
    }

    pub(crate) fn usage_loaded(&mut self, seq: u64, result: Result<Summary, String>) {
        if seq != self.usage_page.seq {
            return;
        }
        self.usage_page.loading = false;
        match result {
            Ok(s) => {
                self.usage_page.summary = Some(s);
                self.usage_page.error = None;
            }
            Err(e) => self.usage_page.error = Some(e),
        }
    }

    pub(crate) fn refresh_usage(&mut self) {
        if self.usage_metric() == Metric::Limits {
            self.usage_page.limits_now = chrono::Utc::now().timestamp_millis();
            let ochre = self.ochre.clone();
            self.spawn_message(async move {
                ochre.refresh_usage_limits(true).await;
                Incoming::Done
            });
        } else {
            self.load_usage();
        }
    }

    pub(crate) fn set_usage_metric(&mut self, m: Metric) {
        self.settings.usage_page.metric = match m {
            Metric::Cost => "cost",
            Metric::Tokens => "tokens",
            Metric::Limits => "limits",
        }
        .into();
        self.save_settings();
        if m == Metric::Limits {
            self.usage_page.limits_now = chrono::Utc::now().timestamp_millis();
        } else if self.usage_page.summary.is_none() && !self.usage_page.loading {
            self.load_usage();
        }
    }

    pub(crate) fn set_usage_days(&mut self, days: u32) {
        if self.settings.usage_page.window_days == days {
            return;
        }
        self.settings.usage_page.window_days = days;
        self.save_settings();
        self.usage_page.hover = None;
        self.load_usage();
    }

    pub(crate) fn toggle_usage_provider(&mut self, key: &str) {
        let hidden = &mut self.settings.usage_page.hidden_providers;
        if key == "all" {
            if hidden.is_empty() {
                *hidden = Provider::ALL.to_vec();
            } else {
                hidden.clear();
            }
        } else if let Some(p) = Provider::from_key(key) {
            if let Some(i) = hidden.iter().position(|h| *h == p) {
                hidden.remove(i);
            } else {
                hidden.push(p);
                hidden.sort();
            }
        }
        self.save_settings();
    }

    pub(crate) fn answer_usage_access(&mut self, allow: bool) {
        let answers: Vec<(Provider, bool)> = self
            .usage_access_requests()
            .into_iter()
            .map(|(p, _)| {
                (
                    p,
                    allow && self.usage_page.access.get(&p).copied().unwrap_or(true),
                )
            })
            .collect();
        match self.ochre.answer_usage_access(&answers) {
            Ok(()) => {
                self.settings = self.ochre.settings();
                self.load_usage();
            }
            Err(e) => self.toast(
                "Could not save usage access",
                Some(e.to_string()),
                true,
                ochre_engine::source_control::Cta::None,
            ),
        }
    }

    /// Ctrl+U, and `c` / `t` / `l` and Ctrl+Shift+1..4 while the page is open.
    pub(crate) fn usage_key(&mut self, event: &rune::KeyEvent, typing: bool) -> bool {
        let ctrl = event.mods.ctrl || event.mods.cmd;
        let ch = match &event.key {
            rune::Key::Text(t) => t.chars().next(),
            rune::Key::Command(c) => Some(*c),
            _ => None,
        }
        .map(|c| c.to_ascii_lowercase());
        if ctrl && !event.mods.shift && !event.mods.alt && ch == Some('u') {
            self.toggle_usage();
            return true;
        }
        if !self.usage_page.open
            || typing
            || self.usage_page.model.is_some()
            || self.usage_page.prices.is_some()
        {
            return false;
        }
        if matches!(event.key, rune::Key::Escape) {
            self.close_usage();
            return true;
        }
        if !ctrl && !event.mods.alt {
            let m = match ch {
                Some('c') => Some(Metric::Cost),
                Some('t') => Some(Metric::Tokens),
                Some('l') => Some(Metric::Limits),
                _ => None,
            };
            if let Some(m) = m {
                self.set_usage_metric(m);
                return true;
            }
        }
        if ctrl && event.mods.shift && self.usage_metric() != Metric::Limits {
            // Shift turns the digits into symbols on most layouts.
            let n = match ch {
                Some('1' | '!') => Some(0),
                Some('2' | '@') => Some(1),
                Some('3' | '#') => Some(2),
                Some('4' | '$') => Some(3),
                _ => None,
            };
            if let Some(n) = n {
                self.set_usage_days(PERIODS[n].0);
                return true;
            }
        }
        false
    }

    pub(crate) fn open_usage_prices(&mut self) {
        let s = &self.settings;
        let mut models: Vec<String> = s
            .usage_price_overrides
            .keys()
            .chain(s.usage_model_aliases.keys())
            .cloned()
            .collect();
        models.sort();
        models.dedup();
        let fmt = |v: Option<f64>| v.map(|v| format!("{v}"));
        let rows = models
            .iter()
            .map(|m| {
                let p = s.usage_price_overrides.get(m);
                PriceRow {
                    model: crate::app::seeded_edit(Some(m)),
                    existing: true,
                    alias: crate::app::seeded_edit(
                        s.usage_model_aliases.get(m).map(String::as_str),
                    ),
                    prices: [
                        crate::app::seeded_edit(
                            fmt(p.map(|p| p.input_cost_per_million_tokens)).as_deref(),
                        ),
                        crate::app::seeded_edit(
                            fmt(p.map(|p| p.output_cost_per_million_tokens)).as_deref(),
                        ),
                        crate::app::seeded_edit(
                            fmt(p.and_then(|p| p.cache_read_cost_per_million_tokens)).as_deref(),
                        ),
                        crate::app::seeded_edit(
                            fmt(p.and_then(|p| p.cache_write_cost_per_million_tokens)).as_deref(),
                        ),
                    ],
                    reset: false,
                }
            })
            .collect();
        let seen = self
            .usage_page
            .summary
            .as_ref()
            .map(|s| self.ochre.usage_models(s))
            .unwrap_or_default();
        self.usage_page.prices = Some(PriceEditor {
            rows,
            error: None,
            models: seen,
        });
    }

    /// Checks and saves the editor (T3's `usagePriceTableChanges`).
    pub(crate) fn save_usage_prices(&mut self) {
        let Some(editor) = self.usage_page.prices.clone() else {
            return;
        };
        let mut prices = self.settings.usage_price_overrides.clone();
        let mut aliases = self.settings.usage_model_aliases.clone();
        let mut seen = std::collections::HashSet::new();
        let fail = |state: &mut AppState, m: &str| {
            if let Some(e) = state.usage_page.prices.as_mut() {
                e.error = Some(m.to_owned());
            }
        };
        for r in &editor.rows {
            let model = r.model.text.trim().to_owned();
            let typed = !model.is_empty()
                || !r.alias.text.trim().is_empty()
                || r.prices.iter().any(|p| !p.text.trim().is_empty());
            if !r.existing && !typed {
                continue;
            }
            if model.is_empty() {
                return fail(self, "Enter a model ID.");
            }
            if !seen.insert(model.clone())
                || (!r.existing && (prices.contains_key(&model) || aliases.contains_key(&model)))
            {
                return fail(self, "This model already has a row. Edit its prices there.");
            }
            if r.reset {
                prices.remove(&model);
                aliases.remove(&model);
                continue;
            }
            let alias = r.alias.text.trim().to_owned();
            if !alias.is_empty() {
                if alias == model {
                    return fail(self, "Map to a different model.");
                }
                aliases.insert(model.clone(), alias);
                prices.remove(&model);
                continue;
            }
            aliases.remove(&model);
            let mut vals = [None; 4];
            for (i, p) in r.prices.iter().enumerate() {
                match parse_price(&p.text) {
                    Ok(v) => vals[i] = v,
                    Err(e) => return fail(self, &e),
                }
            }
            let (Some(input), Some(output)) = (vals[0], vals[1]) else {
                let missing = if vals[0].is_none() { "Input" } else { "Output" };
                return fail(self, &format!("{missing} is required on this computer."));
            };
            prices.insert(
                model,
                ochre_engine::usage::pricing::PriceOverride {
                    input_cost_per_million_tokens: input,
                    output_cost_per_million_tokens: output,
                    cache_read_cost_per_million_tokens: vals[2],
                    cache_write_cost_per_million_tokens: vals[3],
                },
            );
        }
        // Mappings may not loop.
        for start in aliases.keys() {
            let mut cur = start.clone();
            let mut steps = 0;
            while let Some(next) = aliases.get(&cur) {
                cur = next.clone();
                steps += 1;
                if cur == *start || steps > aliases.len() {
                    return fail(self, "Model mappings cannot form a cycle on this computer.");
                }
            }
        }
        self.settings.usage_price_overrides = prices;
        self.settings.usage_model_aliases = aliases;
        self.save_settings();
        self.usage_page.prices = None;
        self.load_usage();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3s_number_formats() {
        assert_eq!(tokens(950.0), "950");
        assert_eq!(tokens(1500.0), "1.50K");
        assert_eq!(tokens(12_345.0), "12.3K");
        assert_eq!(tokens(123_456.0), "123K");
        assert_eq!(tokens(1_234_567.0), "1.23M");
        assert_eq!(tokens(999_999.0), "1M");
        assert_eq!(tokens(2000.0), "2K");
        assert_eq!(usd(1234.567), "$1,234.57");
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(percent(0.125), "12.5%");
        assert_eq!(percent(0.0004), "<0.1%");
        assert_eq!(percent(0.9995), ">99.9%");
        assert_eq!(day_short("2026-03-04"), "Mar 4");
        let (max, ticks) = nice_scale(37.0, 1.0);
        assert_eq!((max, ticks.len()), (40.0, 5));
        assert_eq!(parse_price("1,5"), Ok(Some(1.5)));
        assert!(parse_price("-1").is_err());
    }
}
