//! Subscription limit windows (T3's `ServerProviderUsageLimits` probes): what share of each
//! window an account has used and when it resets, asked of the provider with the CLI's own
//! sign-in. A failed read keeps the last good windows.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use super::Provider;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    Session,
    Weekly,
    Monthly,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    pub id: String,
    pub kind: WindowKind,
    pub label: String,
    /// 0..=100.
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    pub window_duration_mins: Option<i64>,
}

impl LimitWindow {
    /// T3's `remainingPercent`.
    pub fn remaining(&self) -> i64 {
        (100.0 - self.used_percent.clamp(0.0, 100.0)).round() as i64
    }

    /// How much of the window's time has passed (T3's `elapsedShare`).
    pub fn elapsed(&self, now: i64) -> Option<f64> {
        let len = self.window_duration_mins? as f64 * 60_000.0;
        let left = (self.resets_at? - now) as f64;
        (len > 0.0).then(|| ((len - left) / len).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Unavailable {
    Unsupported,
    ProbeFailed,
}

/// One provider's limits.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub checked_at: i64,
    pub windows: Vec<LimitWindow>,
    pub zero_spend_cap: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
    /// A page that shows the usage, when the provider has one.
    pub external_usage: Option<(String, String)>,
    pub unavailable: Option<(Unavailable, Option<String>)>,
}

impl Limits {
    /// T3's `limitsNotice`: why no windows show.
    pub fn notice(&self) -> Option<String> {
        match &self.unavailable {
            Some((Unavailable::Unsupported, m)) => Some(
                m.clone()
                    .unwrap_or_else(|| "This account has no subscription limits.".into()),
            ),
            Some((Unavailable::ProbeFailed, m)) if self.windows.is_empty() => {
                Some(m.clone().unwrap_or_else(|| "Could not read limits.".into()))
            }
            _ if self.windows.is_empty() => Some("No limits reported.".into()),
            _ => None,
        }
    }
}

fn sort(windows: &mut [LimitWindow]) {
    windows.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.id.cmp(&b.id)));
}

fn iso_ms(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.timestamp_millis())
}

fn percent(v: &Value) -> Option<f64> {
    v.as_f64().map(|n| {
        if n.is_finite() {
            n.clamp(0.0, 100.0)
        } else {
            0.0
        }
    })
}

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// (status, body)
fn get(url: &str, headers: &[(&str, String)], timeout: u64) -> Result<(u16, Value), String> {
    let mut req = agent(timeout).get(url);
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let mut res = req.call().map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let text = res
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .unwrap_or_default();
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn failed(message: &str) -> Limits {
    Limits {
        unavailable: Some((Unavailable::ProbeFailed, Some(message.into()))),
        ..Default::default()
    }
}

fn unsupported(message: Option<&str>) -> Limits {
    Limits {
        unavailable: Some((Unavailable::Unsupported, message.map(str::to_owned))),
        ..Default::default()
    }
}

/// Claude's windows from its OAuth usage endpoint, with Claude Code's sign-in.
pub fn claude(config_dir: Option<&Path>, now: i64) -> Limits {
    let dir = config_dir.map_or_else(|| home().join(".claude"), Path::to_path_buf);
    let Some(creds) = read_json(&dir.join(".credentials.json")) else {
        return unsupported(None);
    };
    let oauth = &creds["claudeAiOauth"];
    let Some(token) = oauth["accessToken"].as_str() else {
        return unsupported(None);
    };
    let account = read_json(&dir.join(".claude.json"))
        .or_else(|| read_json(&home().join(".claude.json")))
        .unwrap_or(Value::Null);
    let plan = oauth["subscriptionType"].as_str().map(|s| match s {
        "pro" => "Claude Pro".to_owned(),
        "max" => "Claude Max".to_owned(),
        "team" => "Claude Team".to_owned(),
        "enterprise" => "Claude Enterprise".to_owned(),
        other => other.to_owned(),
    });
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("anthropic-beta", "oauth-2025-04-20".to_owned()),
        ("User-Agent", "claude-cli/2.1.0 (external, cli)".to_owned()),
    ];
    let (status, v) = match get("https://api.anthropic.com/api/oauth/usage", &headers, 10) {
        Ok(r) => r,
        Err(_) => return failed("Could not read limits."),
    };
    if status != 200 {
        return failed("Could not read limits.");
    }
    let mut windows = vec![];
    for (id, kind, label, mins) in [
        ("five_hour", WindowKind::Session, "Session", 300),
        ("seven_day", WindowKind::Weekly, "Weekly", 10080),
    ] {
        if let Some(p) = percent(&v[id]["utilization"]) {
            windows.push(LimitWindow {
                id: id.into(),
                kind,
                label: label.into(),
                used_percent: p,
                resets_at: iso_ms(&v[id]["resets_at"]),
                window_duration_mins: Some(mins),
            });
        }
    }
    for l in v["limits"].as_array().into_iter().flatten() {
        let (Some(p), Some(name)) = (
            percent(&l["percent"]),
            l["scope"]["model"]["display_name"].as_str(),
        ) else {
            continue;
        };
        if !matches!(l["kind"].as_str(), Some("weekly_scoped" | "model_scoped")) {
            continue;
        }
        let token: String = name
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("_");
        windows.push(LimitWindow {
            id: format!("seven_day_{token}"),
            kind: WindowKind::Weekly,
            label: format!("Weekly · {name}"),
            used_percent: p,
            resets_at: iso_ms(&l["resets_at"]),
            window_duration_mins: Some(10080),
        });
    }
    // Monthly spend: the spend cap, else extra usage.
    let spend = &v["spend"];
    let extra = &v["extra_usage"];
    let money = |m: &Value| {
        Some((
            m["amount_minor"].as_f64()?,
            m["currency"].as_str()?.trim().to_owned(),
            m["exponent"].as_i64()?,
        ))
    };
    let monthly = if spend["enabled"] == true
        && let (Some(used), Some(limit)) = (money(&spend["used"]), money(&spend["limit"]))
        && used.1 == limit.1
        && !used.1.is_empty()
        && used.2 == limit.2
        && limit.0 > 0.0
    {
        Some(used.0 / limit.0 * 100.0)
    } else if extra["is_enabled"] == true {
        match (
            extra["used_credits"].as_f64(),
            extra["monthly_limit"].as_f64(),
        ) {
            (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
            _ => extra["utilization"].as_f64(),
        }
    } else {
        None
    };
    if let Some(p) = monthly {
        windows.push(LimitWindow {
            id: "monthly_spend".into(),
            kind: WindowKind::Monthly,
            label: "Monthly spend".into(),
            used_percent: p.clamp(0.0, 100.0),
            resets_at: None,
            window_duration_mins: None,
        });
    }
    sort(&mut windows);
    Limits {
        checked_at: now,
        windows,
        zero_spend_cap: extra["is_enabled"] == true && extra["monthly_limit"].as_f64() == Some(0.0),
        email: account["oauthAccount"]["emailAddress"]
            .as_str()
            .map(str::to_owned),
        plan,
        external_usage: None,
        unavailable: None,
    }
}

fn codex_kind(mins: i64) -> (WindowKind, &'static str) {
    if mins >= 43_200 {
        (WindowKind::Monthly, "Monthly")
    } else if mins >= 10_080 {
        (WindowKind::Weekly, "Weekly")
    } else {
        (WindowKind::Session, "Session")
    }
}

/// Codex's windows from ChatGPT's usage endpoint, with Codex's sign-in.
pub fn codex(now: i64) -> Limits {
    let dir = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"));
    let Some(auth) = read_json(&dir.join("auth.json")) else {
        return unsupported(None);
    };
    let tokens = &auth["tokens"];
    let (Some(token), Some(account)) = (
        tokens["access_token"].as_str(),
        tokens["account_id"].as_str(),
    ) else {
        // An API key has no subscription windows.
        return unsupported(None);
    };
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("OpenAI-Beta", "codex-1".to_owned()),
        ("Originator", "Codex Desktop".to_owned()),
        ("Chatgpt-Account-Id", account.to_owned()),
        ("User-Agent", "ochre".to_owned()),
    ];
    let Ok((200, v)) = get("https://chatgpt.com/backend-api/wham/usage", &headers, 10) else {
        return failed("Could not read limits.");
    };
    let plan = v["plan_type"].as_str().map(str::to_owned);
    let free = matches!(plan.as_deref(), Some("free" | "go"));
    let mut windows = vec![];
    for (id, key, fallback) in [
        ("primary", "primary_window", if free { 43_200 } else { 300 }),
        ("secondary", "secondary_window", 10_080),
    ] {
        let w = &v["rate_limit"][key];
        let Some(p) = percent(&w["used_percent"]) else {
            continue;
        };
        let mins = w["limit_window_seconds"]
            .as_i64()
            .filter(|s| *s > 0)
            .map_or(fallback, |s| s / 60);
        let (kind, label) = codex_kind(mins);
        windows.push(LimitWindow {
            id: id.into(),
            kind,
            label: label.into(),
            used_percent: p,
            resets_at: w["reset_at"].as_i64().map(|s| s * 1000),
            window_duration_mins: Some(mins),
        });
    }
    sort(&mut windows);
    Limits {
        checked_at: now,
        windows,
        plan,
        external_usage: Some((
            "ChatGPT usage".into(),
            "https://chatgpt.com/#settings/Usage".into(),
        )),
        ..Default::default()
    }
}

/// Grok's subscription credits, with the Grok CLI's sign-in.
pub fn grok(now: i64) -> Limits {
    if std::env::var_os("XAI_API_KEY").is_some_and(|v| !v.is_empty()) {
        return unsupported(None);
    }
    let dir = std::env::var_os("GROK_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".grok"));
    let auth = std::env::var("GROK_AUTH")
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .or_else(|| read_json(&dir.join("auth.json")));
    let Some(auth) = auth else {
        return unsupported(None);
    };
    let entry = [
        "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828",
        "https://accounts.x.ai/sign-in",
    ]
    .iter()
    .map(|k| &auth[*k])
    .find(|e| e.is_object());
    let Some(entry) = entry.filter(|e| e["auth_mode"] != "api_key") else {
        return unsupported(None);
    };
    let Some(key) = entry["key"]
        .as_str()
        .or(entry["access_token"].as_str())
        .or(entry["token"].as_str())
    else {
        return unsupported(None);
    };
    let headers = [("Authorization", format!("Bearer {key}"))];
    let (status, v) = match get(
        "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
        &headers,
        10,
    ) {
        Ok(r) => r,
        Err(_) => return failed("Grok could not read usage limits."),
    };
    if status == 403 && v.to_string().contains("WKE=privacy-mode:") {
        return failed("Switch your xAI account to Privacy Mode to show Grok usage limits.");
    }
    if status != 200 {
        return failed("Grok could not read usage limits.");
    }
    let c = &v["config"];
    let period = &c["currentPeriod"];
    let (start, end) = (iso_ms(&period["start"]), iso_ms(&period["end"]));
    let (kind, label) = match period["type"].as_str() {
        Some("USAGE_PERIOD_TYPE_WEEKLY") => (WindowKind::Weekly, "Weekly"),
        Some("USAGE_PERIOD_TYPE_MONTHLY") => (WindowKind::Monthly, "Monthly"),
        _ => (WindowKind::Other, "Subscription"),
    };
    let valid_period = matches!((start, end), (Some(s), Some(e)) if s < e);
    let used = percent(&c["creditUsagePercent"])
        .or_else(|| (valid_period && kind != WindowKind::Other).then_some(0.0));
    let windows = used
        .map(|p| {
            vec![LimitWindow {
                id: "subscription".into(),
                kind,
                label: label.into(),
                used_percent: p,
                resets_at: end,
                window_duration_mins: match (start, end) {
                    (Some(s), Some(e)) if e > s => Some((e - s) / 60_000),
                    _ => None,
                },
            }]
        })
        .unwrap_or_default();
    Limits {
        checked_at: now,
        windows,
        email: entry["email"].as_str().map(str::to_owned),
        ..Default::default()
    }
}

/// OpenCode Go's windows, with its Go key.
pub fn opencode_go(now: i64) -> Limits {
    let mut keys: Vec<String> = vec![];
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local").join("share"))
        .join("opencode");
    let db_name = std::env::var("OPENCODE_DB").unwrap_or_else(|_| "opencode.db".into());
    if let Ok(db) = rusqlite::Connection::open_with_flags(
        data.join(db_name),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) && let Ok(mut q) = db.prepare(
        "SELECT value FROM credential WHERE integration_id IN ('opencode', 'opencode-go') AND (active IS NULL OR active != 0)",
    ) {
        for v in q
            .query_map([], |r| r.get::<_, String>(0))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(v) = serde_json::from_str::<Value>(&v)
                && v["type"] == "key"
                && (v["metadata"]["server"].is_null()
                    || v["metadata"]["server"] == "https://opencode.ai/console")
                && let Some(k) = v["key"].as_str()
            {
                keys.push(k.to_owned());
            }
        }
    }
    if let Some(auth) = read_json(&data.join("auth.json"))
        && auth["opencode-go"]["type"] == "api"
        && let Some(k) = auth["opencode-go"]["key"].as_str()
    {
        keys.push(k.to_owned());
    }
    if let Ok(k) = std::env::var("OPENCODE_API_KEY") {
        keys.push(k);
    }
    keys.retain(|k| !k.trim().is_empty());
    keys.dedup();
    if keys.is_empty() {
        return unsupported(None);
    }
    for (i, key) in keys.iter().enumerate() {
        let headers = [("Authorization", format!("Bearer {key}"))];
        let (status, v) = match get("https://opencode.ai/zen/go/v1/usage", &headers, 5) {
            Ok(r) => r,
            Err(_) => return failed("OpenCode Go could not read usage."),
        };
        if matches!(status, 401 | 403) {
            if i + 1 == keys.len() {
                return unsupported(None);
            }
            continue;
        }
        if status != 200 {
            return failed("OpenCode Go could not read usage.");
        }
        let mut windows = vec![];
        for (k, id, kind, label, mins) in [
            (
                "rolling",
                "go_rolling",
                WindowKind::Session,
                "Go · Session",
                Some(300),
            ),
            (
                "weekly",
                "go_weekly",
                WindowKind::Weekly,
                "Go · Weekly",
                Some(10080),
            ),
            (
                "monthly",
                "go_monthly",
                WindowKind::Monthly,
                "Go · Monthly",
                None,
            ),
        ] {
            if let Some(p) = percent(&v["usage"][k]["percent"]) {
                windows.push(LimitWindow {
                    id: id.into(),
                    kind,
                    label: label.into(),
                    used_percent: p,
                    resets_at: iso_ms(&v["usage"][k]["resetsAt"])
                        .or_else(|| v["usage"][k]["resetsAt"].as_i64()),
                    window_duration_mins: mins,
                });
            }
        }
        sort(&mut windows);
        return Limits {
            checked_at: now,
            windows,
            ..Default::default()
        };
    }
    unsupported(None)
}

/// A provider's limits now.
pub fn read(provider: Provider, claude_dir: Option<&Path>, now: i64) -> Limits {
    match provider {
        Provider::Claude => claude(claude_dir, now),
        Provider::Codex => codex(now),
        Provider::Grok => grok(now),
        Provider::Opencode => opencode_go(now),
        // Pi holds no subscription of its own: its providers set the limits.
        Provider::Pi => unsupported(None),
        // Muse reports its windows while a session runs (`usage/changed`); nothing is read here.
        Provider::Muse => unsupported(Some("Muse Code reports its limits while a session runs.")),
    }
}

/// A failed read keeps the last good windows (T3's `resolveUsageLimitsAfterProbe`).
pub fn after_probe(previous: Option<&Limits>, next: Limits) -> Limits {
    match (previous, &next.unavailable) {
        (Some(prev), Some((Unavailable::ProbeFailed, _))) if !prev.windows.is_empty() => Limits {
            unavailable: next.unavailable.clone(),
            ..prev.clone()
        },
        _ => next,
    }
}

/// `d h`, `h m` or `m` (T3's `formatDuration`).
pub fn duration(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    let (d, h, m) = (m / 1440, m / 60 % 24, m % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// "resets in 2h 5m" (T3's `formatResetsIn`, full style).
pub fn resets_in(w: &LimitWindow, now: i64) -> Option<String> {
    let at = w.resets_at?;
    Some(if at <= now {
        "resets now".into()
    } else if at - now < 60_000 {
        "Resets momentarily".into()
    } else {
        format!("resets in {}", duration(at - now))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_math_and_a_failed_read() {
        let w = LimitWindow {
            id: "five_hour".into(),
            kind: WindowKind::Session,
            label: "Session".into(),
            used_percent: 37.4,
            resets_at: Some(3 * 3_600_000),
            window_duration_mins: Some(300),
        };
        assert_eq!(w.remaining(), 63);
        assert_eq!(
            w.elapsed(3_600_000).map(|e| (e * 100.0).round()),
            Some(60.0)
        );
        assert_eq!(resets_in(&w, 0).as_deref(), Some("resets in 3h 0m"));
        assert_eq!(duration(2 * 86_400_000 + 3_600_000), "2d 1h");
        let good = Limits {
            windows: vec![w],
            ..Default::default()
        };
        let kept = after_probe(Some(&good), failed("Could not read limits."));
        assert_eq!(kept.windows.len(), 1);
        assert_eq!(kept.notice(), None);
        assert_eq!(
            failed("Could not read limits.").notice().as_deref(),
            Some("Could not read limits.")
        );
        assert_eq!(codex_kind(10_080).0, WindowKind::Weekly);
    }
}
