//! T3's preview browser without the browser itself: the address bar's rules
//! (`packages/shared/src/preview.ts`), the per-project "Recently used" history
//! (`browserHistoryStore.ts`) and the per-thread tab registry (`preview/Manager.ts`). The UI
//! owns the web views; this is what agents and the CLI can read and drive.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use ochre_core::ThreadId;
use serde::{Deserialize, Serialize};
use url::Url;

// ---------------------------------------------------------------------------------------------
// Address bar

/// Why an address could not be opened (T3's `PreviewUrlNormalizationError.reason`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UrlError {
    Empty,
    Parse,
    UnsupportedProtocol(String),
}

impl std::fmt::Display for UrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UrlError::Empty => write!(f, "Invalid preview URL (empty)."),
            UrlError::Parse => write!(f, "Invalid preview URL (parse)."),
            UrlError::UnsupportedProtocol(p) => {
                write!(f, "Invalid preview URL (unsupported-protocol: {p}).")
            }
        }
    }
}

impl std::error::Error for UrlError {}

const KNOWN_NON_WEB_SCHEMES: [&str; 14] = [
    "about:",
    "blob:",
    "chrome:",
    "data:",
    "file:",
    "ftp:",
    "javascript:",
    "mailto:",
    "sms:",
    "ssh:",
    "tel:",
    "view-source:",
    "ws:",
    "wss:",
];

/// T3's `normalizeHostname`: lower case, no brackets, no trailing dots.
pub fn normalize_hostname(host: &str) -> String {
    host.to_lowercase()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_owned()
}

/// `127.x.x.x`, `localhost` and `::1` (T3's `isLocalLoopbackHost`).
pub fn is_local_loopback_host(host: &str) -> bool {
    let normalized = normalize_hostname(host);
    if normalized == "localhost" || normalized == "::1" {
        return true;
    }
    let parts: Vec<&str> = normalized.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars().all(|c| c.is_ascii_digit())
                && p.parse::<u32>().is_ok_and(|n| n <= 255)
        })
        && parts[0] == "127"
}

/// The scheme of `raw` with its colon, lower case: `mailto:` for `mailto:a@b`.
fn url_protocol(raw: &str) -> Option<String> {
    let mut chars = raw.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    for (i, c) in chars {
        if c == ':' {
            return Some(raw[..=i].to_lowercase());
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return None;
        }
    }
    None
}

fn has_scheme_with_authority(raw: &str) -> bool {
    url_protocol(raw).is_some_and(|p| raw[p.len()..].starts_with("//"))
}

/// `localhost`, `127.0.0.1`, `0.0.0.0` or `[::1]` at the start, then `:`, `/` or the end.
fn loopback_prefix(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    ["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "[::]"]
        .iter()
        .any(|p| {
            lower
                .strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
        })
}

/// `host:123` at the start, then `/`, `?`, `#` or the end.
fn bare_host_port(raw: &str) -> bool {
    let Some((host, rest)) = raw.split_once(':') else {
        return false;
    };
    if host.is_empty() || host.contains(['/', '?', '#', '@']) {
        return false;
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && rest[digits..]
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '/' | '?' | '#'))
}

/// `localhost`, a dotted-quad or a bracketed IPv6 address.
fn address_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()))
}

/// `a.b`, `a.b.c.`: labels with a dot between them.
fn dotted_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2 && labels.iter().all(|l| !l.is_empty())
}

/// T3's `normalizePreviewUrl`: an http(s) address from what was typed. A bare host is https, a
/// loopback one http; anything with another scheme is refused.
pub fn normalize_preview_url(raw: &str) -> Result<String, UrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UrlError::Empty);
    }
    if let Some(protocol) = url_protocol(trimmed)
        && KNOWN_NON_WEB_SCHEMES.contains(&protocol.as_str())
    {
        return Err(UrlError::UnsupportedProtocol(protocol));
    }
    let use_http = loopback_prefix(trimmed);
    let explicit = has_scheme_with_authority(trimmed);
    let candidate = if explicit {
        trimmed.to_owned()
    } else {
        format!("{}://{trimmed}", if use_http { "http" } else { "https" })
    };
    let parsed = Url::parse(&candidate).map_err(|_| UrlError::Parse)?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(UrlError::UnsupportedProtocol(format!(
            "{}:",
            parsed.scheme()
        )));
    }
    // RFC 6761 keeps every *.localhost name on loopback, and Chromium resolves them there.
    let host = parsed.host_str().unwrap_or_default();
    let loopback = is_local_loopback_host(host) || normalize_hostname(host).ends_with(".localhost");
    if !explicit && !use_http && loopback {
        return Url::parse(&format!("http://{trimmed}"))
            .map(|u| u.to_string())
            .map_err(|_| UrlError::Parse);
    }
    Ok(parsed.to_string())
}

/// Address bar search URL templates; `%s` is replaced with the encoded query.
pub const SEARCH_ENGINES: [(&str, &str); 6] = [
    ("duckduckgo", "https://duckduckgo.com/?q=%s"),
    ("google", "https://www.google.com/search?q=%s"),
    ("bing", "https://www.bing.com/search?q=%s"),
    ("brave", "https://search.brave.com/search?q=%s"),
    ("kagi", "https://kagi.com/search?q=%s"),
    ("ecosia", "https://www.ecosia.org/search?q=%s"),
];

/// T3's default engine.
pub const DEFAULT_SEARCH_URL: &str = "https://duckduckgo.com/?q=%s";

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn fill_search_template(template: &str, query: &str) -> String {
    template.replace("%s", &encode_uri_component(query))
}

/// T3's `isValidSearchUrlTemplate`: an http(s) URL with `%s` where the query goes, and not in
/// the host or the credentials.
pub fn is_valid_search_url_template(template: &str) -> bool {
    if !template.contains("%s") {
        return false;
    }
    let authority = |url: &Url| {
        format!(
            "{}:{}@{}",
            url.username(),
            url.password().unwrap_or_default(),
            url.host_str().unwrap_or_default()
        )
    };
    let (Ok(a), Ok(b)) = (
        Url::parse(&fill_search_template(template, "a")),
        Url::parse(&fill_search_template(template, "b")),
    ) else {
        return false;
    };
    matches!(a.scheme(), "http" | "https") && authority(&a) == authority(&b) && a.port() == b.port()
}

/// T3's `resolveSearchUrlTemplate`: the chosen engine's template; an unusable custom one falls
/// back to DuckDuckGo so a query typed in the address bar always searches.
pub fn resolve_search_url_template(engine: &str, custom: &str) -> String {
    if engine != "custom" {
        return SEARCH_ENGINES
            .iter()
            .find(|(name, _)| *name == engine)
            .map_or(DEFAULT_SEARCH_URL, |(_, template)| template)
            .to_owned();
    }
    let custom = custom.trim();
    if is_valid_search_url_template(custom) {
        custom.to_owned()
    } else {
        DEFAULT_SEARCH_URL.to_owned()
    }
}

/// T3's `resolveAddressBarInput`: what the address bar's text opens: an address, a bare host, or
/// a search.
pub fn resolve_address_bar_input(raw: &str, search_template: &str) -> Result<String, UrlError> {
    let trimmed = raw.trim();
    if has_scheme_with_authority(trimmed) || trimmed.is_empty() {
        return normalize_preview_url(trimmed);
    }
    if !trimmed.contains(char::is_whitespace) {
        // An explicit scheme is refused before it can be misread as host and credentials.
        if let Some(protocol) = url_protocol(trimmed)
            && (KNOWN_NON_WEB_SCHEMES.contains(&protocol.as_str()) || !bare_host_port(trimmed))
        {
            if protocol != "http:" && protocol != "https:" {
                return Err(UrlError::UnsupportedProtocol(protocol));
            }
            return normalize_preview_url(trimmed);
        }
        let authority = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
        let without_user = authority
            .rsplit_once('@')
            .map_or(authority, |(_, rest)| rest);
        let host = match without_user.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
                host
            }
            _ => without_user,
        };
        let has_port = host.len() < without_user.len();
        if (has_port || address_host(host) || dotted_host(host))
            && let Ok(url) = normalize_preview_url(trimmed)
        {
            return Ok(url);
        }
    }
    Ok(fill_search_template(search_template, trimmed))
}

/// `scheme://host[:port]` of an address: what a page's icon stands for.
pub fn url_origin(url: &str) -> Option<String> {
    let origin = Url::parse(url).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// `host:port` of an address, as JavaScript's `URL.host`.
pub fn url_host(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// How a recent page is named when it has no title: host, path, query and fragment, without the
/// scheme and without a lone `/` path.
pub fn history_label(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else {
        return url.to_owned();
    };
    let path = if parsed.path() == "/" {
        ""
    } else {
        parsed.path()
    };
    let query = parsed.query().map(|q| format!("?{q}")).unwrap_or_default();
    let fragment = parsed
        .fragment()
        .map(|f| format!("#{f}"))
        .unwrap_or_default();
    format!(
        "{}{path}{query}{fragment}",
        url_host(url).unwrap_or_default()
    )
}

pub const FAVICON_EXTENSIONS: [&str; 6] = ["png", "ico", "jpg", "gif", "webp", "svg"];

/// The file extension an icon's bytes call for, so a decoder finds its format; none for what is
/// not an image a browser would show.
pub fn sniff_image_extension(bytes: &[u8]) -> Option<&'static str> {
    Some(if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        "ico"
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "jpg"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.windows(4).take(256).any(|w| w == b"<svg") {
        "svg"
    } else {
        return None;
    })
}

/// A local server the empty state offers (T3's `PreviewableServer`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewableServer {
    pub server: crate::port_scanner::DiscoveredLocalServer,
    /// A project script names its address (`previewUrl`).
    pub configured: bool,
    /// The address that opens it, and keys its history.
    pub requested_url: String,
}

fn canonical_server_key(host: &str, port: u16) -> String {
    let host = host.to_lowercase();
    let host = if is_local_loopback_host(&host) || host == "0.0.0.0" || host == "[::1]" {
        "loopback".to_owned()
    } else {
        host
    };
    format!("{host}:{port}")
}

/// T3's `parseLocalUrl`: a loopback http(s) address, with its port.
fn parse_local_url(raw: &str) -> Option<(String, u16, String)> {
    let parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if !is_local_loopback_host(host) {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    Some((host.to_owned(), port, parsed.to_string()))
}

/// T3's `mergeServers`: the live servers, those a project script names first, then by port.
pub fn merge_servers(
    scanner: &[crate::port_scanner::DiscoveredLocalServer],
    configured_urls: &[String],
) -> Vec<PreviewableServer> {
    let mut configured: std::collections::HashMap<String, String> = Default::default();
    for raw in configured_urls {
        if let Some((host, port, url)) = parse_local_url(raw) {
            configured
                .entry(canonical_server_key(&host, port))
                .or_insert(url);
        }
    }
    let mut live: Vec<PreviewableServer> = scanner
        .iter()
        .map(|server| {
            let named = configured.get(&canonical_server_key(&server.host, server.port));
            PreviewableServer {
                server: server.clone(),
                configured: named.is_some(),
                requested_url: named.cloned().unwrap_or_else(|| server.url.clone()),
            }
        })
        .collect();
    live.sort_by_key(|s| (!s.configured, s.server.port));
    live
}

// ---------------------------------------------------------------------------------------------
// History

pub const HISTORY_MAX_ENTRIES_PER_PROJECT: usize = 50;
pub const HISTORY_MAX_PROJECTS: usize = 20;
const HISTORY_MAX_URL_LENGTH: usize = 2048;
const HISTORY_MAX_TITLE_LENGTH: usize = 512;
/// What "Recently used" shows.
pub const RECENT_URL_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub url: String,
    /// Milliseconds since the epoch.
    pub last_visited_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// T3's `normalizeHistoryUrl`: the address without credentials, or none when it is not a
/// preview address or is too long.
pub fn normalize_history_url(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(&normalize_preview_url(raw).ok()?).ok()?;
    parsed.set_username("").ok()?;
    parsed.set_password(None).ok()?;
    let href = parsed.to_string();
    (href.len() <= HISTORY_MAX_URL_LENGTH).then_some(href)
}

/// Visits to any loopback address of this machine count as one page.
fn visit_key(normalized: &str) -> String {
    let Ok(mut parsed) = Url::parse(normalized) else {
        return normalized.to_owned();
    };
    let host = normalize_hostname(parsed.host_str().unwrap_or_default());
    if is_local_loopback_host(&host) || host == "0.0.0.0" {
        parsed.set_host(Some("localhost")).unwrap_or_default();
    }
    parsed.to_string()
}

fn title_key(normalized: &str) -> String {
    let key = visit_key(normalized);
    let Ok(mut parsed) = Url::parse(&key) else {
        return key;
    };
    let path = parsed.path().to_owned();
    if path != "/" && path.ends_with('/') {
        parsed.set_path(&path[..path.len() - 1]);
    }
    parsed.to_string()
}

fn is_stable_local(normalized: &str) -> bool {
    Url::parse(normalized)
        .ok()
        .and_then(|u| u.host_str().map(normalize_hostname))
        .is_some_and(|host| is_local_loopback_host(&host) || host == "0.0.0.0")
}

/// T3's `upsertHistoryEntry`: the visit moves to the front (or into its place by time with
/// `insert_ordered`), the page keeps its stable local address and title.
pub fn upsert_history_entry(
    entries: &[HistoryEntry],
    url: &str,
    at: i64,
    insert_ordered: bool,
) -> Vec<HistoryEntry> {
    let key = visit_key(url);
    let existing = entries.iter().find(|e| visit_key(&e.url) == key);
    let rest: Vec<HistoryEntry> = entries
        .iter()
        .filter(|e| visit_key(&e.url) != key)
        .cloned()
        .collect();
    let visited_at = match existing {
        Some(e) if insert_ordered && e.last_visited_at > at => e.last_visited_at,
        _ => at,
    };
    let stored_url = match existing {
        Some(e) if is_stable_local(&e.url) || !is_stable_local(url) => e.url.clone(),
        _ => url.to_owned(),
    };
    let entry = HistoryEntry {
        url: stored_url,
        last_visited_at: visited_at,
        title: existing.and_then(|e| e.title.clone()),
    };
    let mut next = rest;
    if insert_ordered {
        let index = next
            .iter()
            .position(|e| e.last_visited_at < entry.last_visited_at);
        match index {
            Some(i) => next.insert(i, entry),
            None => next.push(entry),
        }
    } else {
        next.insert(0, entry);
    }
    next.truncate(HISTORY_MAX_ENTRIES_PER_PROJECT);
    next
}

/// T3's browser history: the pages a project's previews visited, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHistory {
    by_project: BTreeMap<String, Vec<HistoryEntry>>,
}

impl BrowserHistory {
    /// Parses a saved history, dropping what is not a valid address.
    pub fn from_text(text: &str) -> Self {
        let mut history: Self = serde_json::from_str(text).unwrap_or_default();
        history.sanitize();
        history
    }

    pub fn to_text(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// T3's `migratePersistedBrowserHistoryState`: drops what is not a valid address, sorts
    /// newest first, dedupes and caps.
    fn sanitize(&mut self) {
        for entries in self.by_project.values_mut() {
            let mut seen = std::collections::HashSet::new();
            let mut valid: Vec<HistoryEntry> = entries
                .drain(..)
                .filter_map(|e| {
                    let url = normalize_history_url(&e.url)?;
                    Some(HistoryEntry {
                        url,
                        last_visited_at: e.last_visited_at,
                        title: e
                            .title
                            .filter(|t| !t.is_empty())
                            .map(|t| t.chars().take(HISTORY_MAX_TITLE_LENGTH).collect()),
                    })
                })
                .collect();
            valid.sort_by_key(|e| std::cmp::Reverse(e.last_visited_at));
            valid.retain(|e| seen.insert(visit_key(&e.url)));
            valid.truncate(HISTORY_MAX_ENTRIES_PER_PROJECT);
            *entries = valid;
        }
        self.by_project.retain(|_, entries| !entries.is_empty());
        self.evict_excess_projects();
    }

    fn evict_excess_projects(&mut self) {
        if self.by_project.len() <= HISTORY_MAX_PROJECTS {
            return;
        }
        let mut keys: Vec<(String, i64)> = self
            .by_project
            .iter()
            .map(|(k, v)| (k.clone(), v.first().map_or(0, |e| e.last_visited_at)))
            .collect();
        keys.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        for (key, _) in keys.into_iter().skip(HISTORY_MAX_PROJECTS) {
            self.by_project.remove(&key);
        }
    }

    pub fn entries(&self, project: &str) -> &[HistoryEntry] {
        self.by_project.get(project).map_or(&[], Vec::as_slice)
    }

    /// Takes in a project's entries as the host holds them (a client's copy of the history).
    pub fn set_entries(&mut self, project: &str, entries: Vec<HistoryEntry>) {
        if entries.is_empty() {
            self.by_project.remove(project);
        } else {
            self.by_project.insert(project.to_owned(), entries);
        }
    }

    pub fn has_project(&self, project: &str) -> bool {
        self.by_project.contains_key(project)
    }

    /// Records a visit; returns whether anything changed.
    pub fn record_visit(&mut self, project: &str, url: &str, at: i64) -> bool {
        let Some(normalized) = normalize_history_url(url) else {
            return false;
        };
        let entries = self.by_project.entry(project.to_owned()).or_default();
        let ordered = entries.first().is_some_and(|e| e.last_visited_at > at);
        *entries = upsert_history_entry(entries, &normalized, at, ordered);
        self.evict_excess_projects();
        true
    }

    /// T3's `setTitleForUrl`; with `only_if_untitled` it only fills a missing title.
    pub fn set_title(
        &mut self,
        project: &str,
        url: &str,
        title: &str,
        only_if_untitled: bool,
    ) -> bool {
        let Some(normalized) = normalize_history_url(url) else {
            return false;
        };
        let trimmed: String = title
            .trim()
            .chars()
            .take(HISTORY_MAX_TITLE_LENGTH)
            .collect();
        if trimmed.is_empty() {
            return false;
        }
        let key = title_key(&normalized);
        let Some(entry) = self
            .by_project
            .get_mut(project)
            .and_then(|entries| entries.iter_mut().find(|e| title_key(&e.url) == key))
        else {
            return false;
        };
        if entry.title.as_deref() == Some(trimmed.as_str())
            || (only_if_untitled && entry.title.is_some())
        {
            return false;
        }
        entry.title = Some(trimmed);
        true
    }

    pub fn remove_url(&mut self, project: &str, url: &str) -> bool {
        let Some(normalized) = normalize_history_url(url) else {
            return false;
        };
        let Some(entries) = self.by_project.get_mut(project) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|e| e.url != normalized);
        let changed = entries.len() != before;
        if entries.is_empty() {
            self.by_project.remove(project);
        }
        changed
    }
}

// ---------------------------------------------------------------------------------------------
// Zoom, appearance and viewport

/// T3's `PREVIEW_ZOOM_LEVELS`.
pub const ZOOM_LEVELS: [f64; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

/// The step of `ZOOM_LEVELS` nearest to `factor`.
fn zoom_step(factor: f64) -> usize {
    ZOOM_LEVELS
        .iter()
        .enumerate()
        .min_by(|a, b| {
            (a.1 - factor)
                .abs()
                .partial_cmp(&(b.1 - factor).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(7, |(i, _)| i)
}

/// T3's `nextZoomLevel`.
pub fn next_zoom_level(current: f64, zoom_in: bool) -> f64 {
    let step = zoom_step(current);
    let next = if zoom_in {
        (step + 1).min(ZOOM_LEVELS.len() - 1)
    } else {
        step.saturating_sub(1)
    };
    ZOOM_LEVELS[next]
}

/// The `prefers-color-scheme` a preference asks pages for; none follows the system.
pub fn emulated_color_scheme(appearance: &str) -> &'static str {
    match appearance {
        "light" => "light",
        "dark" => "dark",
        _ => "",
    }
}

pub const VIEWPORT_MIN_DIMENSION: u32 = 240;
pub const VIEWPORT_MAX_DIMENSION: u32 = 3840;
pub const VIEWPORT_MAX_AREA: u32 = 3840 * 2160;

/// T3's `PreviewViewportSetting`: the tab fills the panel, or shows a CSS size of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Viewport {
    #[default]
    Fill,
    Freeform {
        width: u32,
        height: u32,
    },
    Preset {
        id: String,
        width: u32,
        height: u32,
    },
}

impl Viewport {
    /// The CSS size, none for Fill.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            Viewport::Fill => None,
            Viewport::Freeform { width, height } | Viewport::Preset { width, height, .. } => {
                Some((*width, *height))
            }
        }
    }

    /// A size inside T3's limits (240 to 3840 a side, 3840 x 2160 in area), or the nearest one.
    pub fn freeform(width: u32, height: u32) -> Self {
        let clamp = |v: u32| v.clamp(VIEWPORT_MIN_DIMENSION, VIEWPORT_MAX_DIMENSION);
        let (mut w, mut h) = (clamp(width), clamp(height));
        if u64::from(w) * u64::from(h) > u64::from(VIEWPORT_MAX_AREA) {
            let k = (f64::from(VIEWPORT_MAX_AREA) / (f64::from(w) * f64::from(h))).sqrt();
            w = clamp((f64::from(w) * k).floor() as u32);
            h = clamp((f64::from(h) * k).floor() as u32);
        }
        Viewport::Freeform {
            width: w,
            height: h,
        }
    }

    /// The same size turned a quarter (T3's rotate).
    pub fn rotated(&self) -> Self {
        match self {
            Viewport::Fill => Viewport::Fill,
            Viewport::Freeform { width, height } => Viewport::freeform(*height, *width),
            Viewport::Preset { width, height, .. } => Viewport::freeform(*height, *width),
        }
    }
}

/// One of T3's device sizes (`previewViewport.ts`, in Chrome DevTools' order).
pub struct ViewportPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
}

pub const VIEWPORT_PRESETS: [ViewportPreset; 17] = [
    ViewportPreset {
        id: "iphone-se",
        label: "iPhone SE",
        width: 375,
        height: 667,
    },
    ViewportPreset {
        id: "iphone-xr",
        label: "iPhone XR",
        width: 414,
        height: 896,
    },
    ViewportPreset {
        id: "iphone-12-pro",
        label: "iPhone 12 Pro",
        width: 390,
        height: 844,
    },
    ViewportPreset {
        id: "iphone-14-pro-max",
        label: "iPhone 14 Pro Max",
        width: 430,
        height: 932,
    },
    ViewportPreset {
        id: "pixel-7",
        label: "Pixel 7",
        width: 412,
        height: 915,
    },
    ViewportPreset {
        id: "samsung-galaxy-s8-plus",
        label: "Samsung Galaxy S8+",
        width: 360,
        height: 740,
    },
    ViewportPreset {
        id: "samsung-galaxy-s20-ultra",
        label: "Samsung Galaxy S20 Ultra",
        width: 412,
        height: 915,
    },
    ViewportPreset {
        id: "ipad-mini",
        label: "iPad Mini",
        width: 768,
        height: 1024,
    },
    ViewportPreset {
        id: "ipad-air",
        label: "iPad Air",
        width: 820,
        height: 1180,
    },
    ViewportPreset {
        id: "ipad-pro",
        label: "iPad Pro",
        width: 1024,
        height: 1366,
    },
    ViewportPreset {
        id: "surface-pro-7",
        label: "Surface Pro 7",
        width: 912,
        height: 1368,
    },
    ViewportPreset {
        id: "surface-duo",
        label: "Surface Duo",
        width: 540,
        height: 720,
    },
    ViewportPreset {
        id: "galaxy-z-fold-5",
        label: "Galaxy Z Fold 5",
        width: 344,
        height: 882,
    },
    ViewportPreset {
        id: "asus-zenbook-fold",
        label: "Asus Zenbook Fold",
        width: 853,
        height: 1280,
    },
    ViewportPreset {
        id: "samsung-galaxy-a51-71",
        label: "Samsung Galaxy A51/71",
        width: 412,
        height: 914,
    },
    ViewportPreset {
        id: "nest-hub",
        label: "Nest Hub",
        width: 1024,
        height: 600,
    },
    ViewportPreset {
        id: "nest-hub-max",
        label: "Nest Hub Max",
        width: 1280,
        height: 800,
    },
];

pub fn viewport_preset(id: &str) -> Option<&'static ViewportPreset> {
    VIEWPORT_PRESETS.iter().find(|p| p.id == id)
}

pub const DEVICE_TOOLBAR_HEIGHT: f32 = 38.0;
pub const VIEWPORT_RESIZE_RAIL: f32 = 10.0;

/// Where a tab's page sits in its area, and how it is scaled to fit (T3's
/// `resolveBrowserViewportLayout` / `resolveBrowserDeviceViewportLayout`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportLayout {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Below 1 when the CSS size, at the zoom, does not fit and the page is shrunk to it.
    pub scale: f32,
    pub fills: bool,
}

/// `container` is the area given to the viewport; the device toolbar and rails are not in it.
pub fn viewport_layout(container: (f32, f32), viewport: &Viewport, zoom: f64) -> ViewportLayout {
    let (cw, ch) = (container.0.round().max(1.0), container.1.round().max(1.0));
    let Some((w, h)) = viewport.size() else {
        return ViewportLayout {
            x: 0.0,
            y: 0.0,
            width: cw,
            height: ch,
            scale: 1.0,
            fills: true,
        };
    };
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom as f32
    } else {
        1.0
    };
    let (rw, rh) = (w as f32 * zoom, h as f32 * zoom);
    let scale = (cw / rw).min(ch / rh).min(1.0);
    let (vw, vh) = (rw * scale, rh * scale);
    ViewportLayout {
        x: ((cw - vw) / 2.0).round().max(0.0),
        y: ((ch - vh) / 2.0).round().max(0.0),
        width: vw,
        height: vh,
        scale,
        fills: false,
    }
}

/// The area a device viewport gets inside a panel with the device toolbar showing.
pub fn device_viewport_area(container: (f32, f32)) -> (f32, f32) {
    (
        (container.0 - VIEWPORT_RESIZE_RAIL * 2.0).max(1.0),
        (container.1 - DEVICE_TOOLBAR_HEIGHT - VIEWPORT_RESIZE_RAIL).max(1.0),
    )
}

/// [`viewport_layout`] with the toolbar: offsets are in the whole panel.
pub fn device_viewport_layout(
    container: (f32, f32),
    viewport: &Viewport,
    zoom: f64,
) -> ViewportLayout {
    let mut layout = viewport_layout(device_viewport_area(container), viewport, zoom);
    layout.x += VIEWPORT_RESIZE_RAIL;
    layout.y += DEVICE_TOOLBAR_HEIGHT;
    layout
}

/// The rail a viewport is dragged from (T3's `BrowserViewportResizeDirection`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDirection {
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
    NorthWest,
}

impl ResizeDirection {
    fn east(self) -> bool {
        matches!(self, Self::East | Self::NorthEast | Self::SouthEast)
    }
    fn west(self) -> bool {
        matches!(self, Self::West | Self::NorthWest | Self::SouthWest)
    }
    fn north(self) -> bool {
        matches!(self, Self::North | Self::NorthEast | Self::NorthWest)
    }
    fn south(self) -> bool {
        matches!(self, Self::South | Self::SouthEast | Self::SouthWest)
    }
}

/// JavaScript's `Math.round`: halves go up.
fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

fn clamp_dimension(v: f64) -> u32 {
    v.clamp(
        f64::from(VIEWPORT_MIN_DIMENSION),
        f64::from(VIEWPORT_MAX_DIMENSION),
    ) as u32
}

/// T3's `resizeAtAspectRatio`: the size nearest `desired` along the primary axis that keeps the
/// ratio inside the limits.
fn resize_at_aspect_ratio(desired: f64, aspect: f64, width_first: bool) -> (u32, u32) {
    let (min, max_dim, max_area) = (
        f64::from(VIEWPORT_MIN_DIMENSION),
        f64::from(VIEWPORT_MAX_DIMENSION),
        f64::from(VIEWPORT_MAX_AREA),
    );
    if width_first {
        let minimum = min.max(min * aspect).ceil();
        let maximum = max_dim
            .min(max_dim * aspect)
            .min((max_area * aspect).sqrt())
            .floor();
        let mut width = maximum.min(minimum.max(js_round(desired)));
        let mut height = js_round(width / aspect);
        while width * height > max_area && width > minimum {
            width -= 1.0;
            height = js_round(width / aspect);
        }
        return (width as u32, height as u32);
    }
    let minimum = min.max(min / aspect).ceil();
    let maximum = max_dim
        .min(max_dim / aspect)
        .min((max_area / aspect).sqrt())
        .floor();
    let mut height = maximum.min(minimum.max(js_round(desired)));
    let mut width = js_round(height * aspect);
    while width * height > max_area && height > minimum {
        height -= 1.0;
        width = js_round(height * aspect);
    }
    (width as u32, height as u32)
}

/// T3's `resizeFreeformViewport`: a CSS size moved by `delta` screen pixels at `zoom`, from
/// `direction`'s rail, within the limits and (when given) at a fixed width-to-height ratio.
pub fn resize_freeform_viewport(
    start: (u32, u32),
    delta: (f64, f64),
    zoom: f64,
    direction: ResizeDirection,
    aspect: Option<f64>,
) -> (u32, u32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let horizontal = if direction.east() {
        delta.0
    } else if direction.west() {
        -delta.0
    } else {
        0.0
    };
    let vertical = if direction.south() {
        delta.1
    } else if direction.north() {
        -delta.1
    } else {
        0.0
    };
    let (start_w, start_h) = (f64::from(start.0), f64::from(start.1));
    let desired_w = start_w + horizontal / zoom;
    let desired_h = start_h + vertical / zoom;
    if let Some(aspect) = aspect.filter(|a| a.is_finite() && *a > 0.0) {
        let controls_w =
            horizontal != 0.0 || matches!(direction, ResizeDirection::East | ResizeDirection::West);
        let controls_h =
            vertical != 0.0 || matches!(direction, ResizeDirection::North | ResizeDirection::South);
        let width_first = if controls_w && !controls_h {
            true
        } else if controls_h && !controls_w {
            false
        } else {
            (desired_w - start_w).abs() / start_w >= (desired_h - start_h).abs() / start_h
        };
        return resize_at_aspect_ratio(
            if width_first { desired_w } else { desired_h },
            aspect,
            width_first,
        );
    }
    let (mut width, mut height) = (
        clamp_dimension(js_round(desired_w)),
        clamp_dimension(js_round(desired_h)),
    );
    if u64::from(width) * u64::from(height) <= u64::from(VIEWPORT_MAX_AREA) {
        return (width, height);
    }
    if horizontal.abs() >= vertical.abs() {
        width = (VIEWPORT_MAX_AREA / height).max(VIEWPORT_MIN_DIMENSION);
    } else {
        height = (VIEWPORT_MAX_AREA / width).max(VIEWPORT_MIN_DIMENSION);
    }
    (width, height)
}

/// A page narrower than its area is centered, so its edge moves twice as far as the pointer
/// until it reaches the area's edge (T3's `resizeFromEndRail`).
fn resize_from_end_rail(start: f64, pointer: f64, available: f64) -> f64 {
    let start_edge = if start < available {
        (available + start) / 2.0
    } else {
        start
    };
    let target = start_edge + pointer;
    if target <= available {
        target * 2.0 - available
    } else {
        target
    }
}

fn resize_from_start_rail(start: f64, pointer: f64, available: f64) -> f64 {
    if start > available {
        let to_fit = start - available;
        return if pointer <= to_fit {
            start - pointer
        } else {
            available - (pointer - to_fit) * 2.0
        };
    }
    let target = (available - start) / 2.0 + pointer;
    if target >= 0.0 {
        available - target * 2.0
    } else {
        available - target
    }
}

/// T3's `resizeBrowserViewportFromRail`: the CSS size a rail drag of `pointer` screen pixels
/// from `start` gives, in an `available` area (screen pixels) at `zoom` (the page zoom times the
/// scale the page was shrunk by).
pub fn resize_viewport_from_rail(
    start: (u32, u32),
    pointer: (f64, f64),
    available: (f64, f64),
    zoom: f64,
    direction: ResizeDirection,
    aspect: Option<f64>,
) -> (u32, u32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let (start_w, start_h) = (f64::from(start.0) * zoom, f64::from(start.1) * zoom);
    let desired_w = if direction.east() {
        resize_from_end_rail(start_w, pointer.0, available.0)
    } else if direction.west() {
        resize_from_start_rail(start_w, pointer.0, available.0)
    } else {
        start_w
    };
    let desired_h = if direction.south() {
        resize_from_end_rail(start_h, pointer.1, available.1)
    } else if direction.north() {
        resize_from_start_rail(start_h, pointer.1, available.1)
    } else {
        start_h
    };
    let (dw, dh) = (desired_w - start_w, desired_h - start_h);
    resize_freeform_viewport(
        start,
        (
            if direction.west() { -dw } else { dw },
            if direction.north() { -dh } else { dh },
        ),
        zoom,
        direction,
        aspect,
    )
}

// ---------------------------------------------------------------------------------------------
// Tabs

/// T3's `PreviewNavStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tag")]
pub enum NavStatus {
    Idle,
    Loading {
        url: String,
        title: String,
    },
    Success {
        url: String,
        title: String,
    },
    /// The page could not be shown: an error name from the browser, or a download instead.
    LoadFailed {
        url: String,
        title: String,
        description: String,
        download: Option<Download>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    pub file_name: String,
    /// Where the browser saved it, when it did.
    pub saved_to: Option<String>,
}

impl NavStatus {
    /// The address the tab shows or is on its way to.
    pub fn url(&self) -> Option<&str> {
        match self {
            NavStatus::Idle => None,
            NavStatus::Loading { url, .. }
            | NavStatus::Success { url, .. }
            | NavStatus::LoadFailed { url, .. } => Some(url),
        }
    }

    pub fn title(&self) -> &str {
        match self {
            NavStatus::Idle => "",
            NavStatus::Loading { title, .. }
            | NavStatus::Success { title, .. }
            | NavStatus::LoadFailed { title, .. } => title,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, NavStatus::Loading { .. })
    }
}

/// One browser tab of a thread (T3's `PreviewSessionSnapshot`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewTab {
    pub tab_id: String,
    pub thread_id: ThreadId,
    pub nav: NavStatus,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub favicon: Option<String>,
    pub zoom: f64,
    /// `system`, `light` or `dark`.
    pub appearance: String,
    pub viewport: Viewport,
    /// The browser profile whose cookies and logins the tab uses (T3's `profileId`).
    pub profile_id: String,
    pub updated_at: i64,
}

/// What a tab reports back after the page moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabReport {
    pub nav: NavStatus,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// The tabs of every thread, in the order they were opened (T3's `PreviewManager`).
#[derive(Default)]
pub struct PreviewRegistry {
    tabs: Mutex<Vec<PreviewTab>>,
    sequence: AtomicU64,
    revision: AtomicU64,
    changed: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

fn now_ms() -> i64 {
    ochre_core::time::now_millis()
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

impl PreviewRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<PreviewTab>> {
        self.tabs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        if let Some(changed) = self.changed.get() {
            changed();
        }
    }

    /// Runs `changed` after each new revision, with the tabs perhaps still locked. Only the first
    /// call counts.
    pub fn on_change(&self, changed: impl Fn() + Send + Sync + 'static) {
        self.changed.set(Box::new(changed)).unwrap_or_default();
    }

    /// Tells watchers something about the tabs changed that the registry does not hold (a
    /// recording began or ended).
    pub fn touch(&self) {
        self.bump();
    }

    /// A client's copy takes in the host's tabs; the revision moves when they differ.
    pub fn replace(&self, tabs: Vec<PreviewTab>) -> bool {
        let changed = {
            let mut held = self.lock();
            // The clocks of the two sides differ: a tab that only moved its stamp is the same.
            let same = held.len() == tabs.len()
                && held.iter().zip(&tabs).all(|(a, b)| {
                    let mut a = a.clone();
                    a.updated_at = b.updated_at;
                    a == *b
                });
            if same {
                false
            } else {
                *held = tabs;
                true
            }
        };
        if changed {
            self.bump();
        }
        changed
    }

    /// Puts a tab the host opened into a client's copy.
    pub fn insert(&self, tab: PreviewTab) {
        {
            let mut held = self.lock();
            held.retain(|t| !(t.thread_id == tab.thread_id && t.tab_id == tab.tab_id));
            held.push(tab);
        }
        self.bump();
    }

    /// Every tab of every thread, oldest first.
    pub fn all(&self) -> Vec<PreviewTab> {
        self.lock().clone()
    }

    /// Moves whenever a tab opens, closes or changes.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Opens a tab on `url` (already normalized) or on nothing.
    pub fn open(&self, thread: &ThreadId, url: Option<&str>) -> PreviewTab {
        self.open_with(
            thread,
            url,
            1.0,
            "system",
            Viewport::Fill,
            crate::browser_profile::DEFAULT_ID,
        )
    }

    /// [`Self::open`] with the zoom, appearance and size a new tab starts with.
    pub fn open_with(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        zoom: f64,
        appearance: &str,
        viewport: Viewport,
        profile_id: &str,
    ) -> PreviewTab {
        let n = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let tab = PreviewTab {
            tab_id: format!("tab_{}", to_base36(n)),
            thread_id: thread.clone(),
            nav: url.map_or(NavStatus::Idle, |url| NavStatus::Loading {
                url: url.to_owned(),
                title: String::new(),
            }),
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            zoom,
            appearance: appearance.to_owned(),
            viewport,
            profile_id: profile_id.to_owned(),
            updated_at: now_ms(),
        };
        self.lock().push(tab.clone());
        self.bump();
        tab
    }

    pub fn get(&self, thread: &ThreadId, tab_id: &str) -> Option<PreviewTab> {
        self.lock()
            .iter()
            .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            .cloned()
    }

    /// Every thread's tabs that use a browser profile.
    pub fn in_profile(&self, profile_id: &str) -> Vec<PreviewTab> {
        self.lock()
            .iter()
            .filter(|t| t.profile_id == profile_id)
            .cloned()
            .collect()
    }

    /// A thread's tabs, oldest first.
    pub fn list(&self, thread: &ThreadId) -> Vec<PreviewTab> {
        self.lock()
            .iter()
            .filter(|t| &t.thread_id == thread)
            .cloned()
            .collect()
    }

    /// Records where a tab is now; `false` when the tab is gone or nothing changed.
    pub fn report(&self, thread: &ThreadId, tab_id: &str, report: TabReport) -> bool {
        let changed = {
            let mut tabs = self.lock();
            let Some(tab) = tabs
                .iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            else {
                return false;
            };
            let same = tab.nav == report.nav
                && tab.can_go_back == report.can_go_back
                && tab.can_go_forward == report.can_go_forward;
            if !same {
                tab.nav = report.nav;
                tab.can_go_back = report.can_go_back;
                tab.can_go_forward = report.can_go_forward;
                tab.updated_at = now_ms();
            }
            !same
        };
        if changed {
            self.bump();
        }
        changed
    }

    /// Changes a tab's zoom, appearance or size; `false` when the tab is gone or nothing changed.
    pub fn adjust(
        &self,
        thread: &ThreadId,
        tab_id: &str,
        change: impl FnOnce(&mut PreviewTab),
    ) -> bool {
        let changed = {
            let mut tabs = self.lock();
            let Some(tab) = tabs
                .iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            else {
                return false;
            };
            let before = (tab.zoom, tab.appearance.clone(), tab.viewport.clone());
            change(tab);
            let same = before == (tab.zoom, tab.appearance.clone(), tab.viewport.clone());
            if !same {
                tab.updated_at = now_ms();
            }
            !same
        };
        if changed {
            self.bump();
        }
        changed
    }

    pub fn set_favicon(&self, thread: &ThreadId, tab_id: &str, favicon: &str) {
        let changed = {
            let mut tabs = self.lock();
            tabs.iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
                .is_some_and(|tab| {
                    let same = tab.favicon.as_deref() == Some(favicon);
                    tab.favicon = Some(favicon.to_owned());
                    !same
                })
        };
        if changed {
            self.bump();
        }
    }

    /// Closes one tab, or every tab of the thread; returns the ids closed.
    pub fn close(&self, thread: &ThreadId, tab_id: Option<&str>) -> Vec<String> {
        let mut closed = Vec::new();
        self.lock().retain(|t| {
            let target = &t.thread_id == thread && tab_id.is_none_or(|id| id == t.tab_id);
            if target {
                closed.push(t.tab_id.clone());
            }
            !target
        });
        if !closed.is_empty() {
            self.bump();
        }
        closed
    }
}

// ---------------------------------------------------------------------------------------------
// The wire's view of the tabs

/// The topic a client watches to follow the tabs (the host pushes a [`TabsView`] when they move).
pub const TOPIC: &str = "preview-tabs";

/// A tab being recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingTab {
    pub thread: ThreadId,
    pub tab: String,
}

/// Every thread's tabs, with what is being recorded. A client keeps one copy and reads it in the
/// render path.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabsView {
    pub revision: u64,
    pub tabs: Vec<PreviewTab>,
    pub recording: Vec<RecordingTab>,
}

impl TabsView {
    /// Whether a page open now names `href` as its icon.
    pub fn names_icon(&self, href: &str) -> bool {
        self.tabs.iter().any(|t| t.favicon.as_deref() == Some(href))
    }
}

/// `preview_open`: a tab in the thread on what the address bar would open for `input`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
}

/// `preview_close`: one tab, or every tab of the thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub tab: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub tabs: Vec<String>,
}

/// A tab of a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabParams {
    pub thread: ThreadId,
    pub tab: String,
}

/// `preview_report`: where a tab is now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportParams {
    pub thread: ThreadId,
    pub tab: String,
    pub report: TabReport,
}

/// What `preview_adjust` changes of a tab; a field that is none stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewPatch {
    #[serde(default)]
    pub zoom: Option<f64>,
    #[serde(default)]
    pub appearance: Option<String>,
    #[serde(default)]
    pub viewport: Option<Viewport>,
}

impl PreviewPatch {
    pub fn zoom(zoom: f64) -> Self {
        Self {
            zoom: Some(zoom),
            ..Self::default()
        }
    }

    pub fn appearance(appearance: impl Into<String>) -> Self {
        Self {
            appearance: Some(appearance.into()),
            ..Self::default()
        }
    }

    pub fn viewport(viewport: Viewport) -> Self {
        Self {
            viewport: Some(viewport),
            ..Self::default()
        }
    }

    pub fn apply(&self, tab: &mut PreviewTab) {
        if let Some(zoom) = self.zoom {
            tab.zoom = zoom;
        }
        if let Some(appearance) = &self.appearance {
            tab.appearance.clone_from(appearance);
        }
        if let Some(viewport) = &self.viewport {
            tab.viewport = viewport.clone();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdjustParams {
    pub thread: ThreadId,
    pub tab: String,
    pub patch: PreviewPatch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaviconParams {
    pub thread: ThreadId,
    pub tab: String,
    pub favicon: String,
}

/// A page of a project's history: `record_visit` and `remove_url` take the address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitParams {
    pub project: ochre_core::ProjectId,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleParams {
    pub project: ochre_core::ProjectId,
    pub url: String,
    pub title: String,
    pub only_if_untitled: bool,
}

/// `preview_server_urls_set`: the addresses the empty state also probes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerUrls {
    pub urls: Vec<String>,
}

/// `recording_theme_set`: the window's colours, for the agent's cursor in recordings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingColors {
    pub primary: [u8; 3],
    pub background: [u8; 3],
}

#[cfg(test)]
mod tests {
    #[test]
    fn rails_resize_the_viewport_as_t3_does() {
        use super::ResizeDirection::{East, South, SouthEast};
        let rail = |start, pointer, available, zoom, direction| {
            super::resize_viewport_from_rail(start, pointer, available, zoom, direction, None)
        };
        assert_eq!(
            rail(
                (1120, 818),
                (-100.0, -50.0),
                (1120.0, 818.0),
                1.0,
                SouthEast
            ),
            (920, 718)
        );
        assert_eq!(
            rail((800, 600), (300.0, 0.0), (1200.0, 800.0), 1.0, East),
            (1300, 600)
        );
        assert_eq!(
            rail((560, 409), (-100.0, 0.0), (1120.0, 818.0), 2.0, East),
            (460, 409)
        );
        // Centered pages move their edge twice as fast as the pointer.
        assert_eq!(
            rail((400, 300), (50.0, 0.0), (800.0, 600.0), 1.0, East),
            (500, 300)
        );
        // Limits: at least 240, at most 3840 and 3840 x 2160 in area.
        assert_eq!(
            rail((300, 300), (-500.0, 0.0), (800.0, 600.0), 1.0, East).0,
            240
        );
        let big = rail((3000, 2000), (900.0, 0.0), (800.0, 600.0), 1.0, East);
        assert!(u64::from(big.0) * u64::from(big.1) <= 3840 * 2160);
        // A locked ratio follows the dragged axis.
        let locked = |start, delta, direction| {
            super::resize_freeform_viewport(start, delta, 1.0, direction, Some(0.5))
        };
        assert_eq!(locked((400, 800), (100.0, 0.0), East), (500, 1000));
        assert_eq!(locked((400, 800), (0.0, 100.0), South), (450, 900));
        assert_eq!(locked((400, 800), (0.0, 0.0), SouthEast), (400, 800));
    }

    use super::*;

    fn resolve(raw: &str) -> String {
        resolve_address_bar_input(raw, DEFAULT_SEARCH_URL).unwrap_or_else(|e| format!("error: {e}"))
    }

    #[test]
    fn a_bare_host_is_https_and_a_loopback_one_http() {
        assert_eq!(
            normalize_preview_url("example.com"),
            Ok("https://example.com/".into())
        );
        assert_eq!(
            normalize_preview_url("localhost:5173"),
            Ok("http://localhost:5173/".into())
        );
        assert_eq!(
            normalize_preview_url("127.0.0.1:3000/app"),
            Ok("http://127.0.0.1:3000/app".into())
        );
        assert_eq!(
            normalize_preview_url("[::1]:8080"),
            Ok("http://[::1]:8080/".into())
        );
        assert_eq!(
            normalize_preview_url("myapp.localhost:3000"),
            Ok("http://myapp.localhost:3000/".into())
        );
        assert_eq!(
            normalize_preview_url("https://localhost:8443/x"),
            Ok("https://localhost:8443/x".into())
        );
    }

    #[test]
    fn other_schemes_and_empty_input_are_refused() {
        assert_eq!(normalize_preview_url("  "), Err(UrlError::Empty));
        assert_eq!(
            normalize_preview_url("file:///etc/hosts"),
            Err(UrlError::UnsupportedProtocol("file:".into()))
        );
        assert_eq!(
            normalize_preview_url("javascript:alert(1)"),
            Err(UrlError::UnsupportedProtocol("javascript:".into()))
        );
        assert_eq!(
            normalize_preview_url("ftp://host/x"),
            Err(UrlError::UnsupportedProtocol("ftp:".into()))
        );
    }

    #[test]
    fn the_address_bar_opens_hosts_and_searches_the_rest() {
        assert_eq!(resolve("example.com/docs"), "https://example.com/docs");
        assert_eq!(resolve("localhost:3000"), "http://localhost:3000/");
        assert_eq!(resolve("192.168.1.5"), "https://192.168.1.5/");
        assert_eq!(resolve("https://a.dev/x?y=1"), "https://a.dev/x?y=1");
        assert_eq!(
            resolve("how do I center a div"),
            "https://duckduckgo.com/?q=how%20do%20I%20center%20a%20div"
        );
        assert_eq!(resolve("rust"), "https://duckduckgo.com/?q=rust");
        assert_eq!(
            resolve("C++ & more"),
            "https://duckduckgo.com/?q=C%2B%2B%20%26%20more"
        );
        assert_eq!(
            resolve("mailto:a@b.co"),
            "error: Invalid preview URL (unsupported-protocol: mailto:)."
        );
        assert_eq!(
            resolve("ftp://x.y"),
            "error: Invalid preview URL (unsupported-protocol: ftp:)."
        );
    }

    #[test]
    fn search_engines_and_custom_templates() {
        assert_eq!(
            resolve_search_url_template("google", ""),
            "https://www.google.com/search?q=%s"
        );
        assert_eq!(
            resolve_search_url_template("custom", "https://s.example/?q=%s"),
            "https://s.example/?q=%s"
        );
        assert_eq!(
            resolve_search_url_template("custom", "https://%s.example/"),
            DEFAULT_SEARCH_URL
        );
        assert_eq!(
            resolve_search_url_template("custom", "no placeholder"),
            DEFAULT_SEARCH_URL
        );
        assert_eq!(
            resolve_address_bar_input("hello world", "https://s.example/?q=%s"),
            Ok("https://s.example/?q=hello%20world".into())
        );
    }

    #[test]
    fn zoom_steps_through_t3s_levels() {
        assert_eq!(next_zoom_level(1.0, true), 1.1);
        assert_eq!(next_zoom_level(1.0, false), 0.9);
        assert_eq!(next_zoom_level(5.0, true), 5.0);
        assert_eq!(next_zoom_level(0.25, false), 0.25);
        // Between levels it moves from the nearest.
        assert_eq!(next_zoom_level(1.2, true), 1.5);
        assert_eq!(next_zoom_level(1.2, false), 1.1);
    }

    #[test]
    fn a_viewport_stays_inside_t3s_limits() {
        assert_eq!(
            Viewport::freeform(100, 99999),
            Viewport::Freeform {
                width: 240,
                height: 3840
            }
        );
        assert_eq!(Viewport::freeform(375, 667).size(), Some((375, 667)));
        let big = Viewport::freeform(3840, 3840).size().expect("size");
        assert!(big.0 * big.1 <= VIEWPORT_MAX_AREA);
        assert_eq!(
            Viewport::freeform(375, 667).rotated().size(),
            Some((667, 375))
        );
        assert_eq!(Viewport::Fill.rotated(), Viewport::Fill);
        assert_eq!(
            viewport_preset("iphone-se").map(|p| (p.width, p.height)),
            Some((375, 667))
        );
        assert_eq!(VIEWPORT_PRESETS.len(), 17);
    }

    #[test]
    fn a_device_viewport_is_centered_and_shrunk_to_fit() {
        let fill = viewport_layout((500.0, 400.0), &Viewport::Fill, 1.0);
        assert!(fill.fills && fill.width == 500.0 && fill.scale == 1.0);
        let phone = Viewport::freeform(375, 667);
        // Fits: centered at its own size.
        let fits = viewport_layout((800.0, 900.0), &phone, 1.0);
        assert_eq!(
            (fits.x, fits.y, fits.width, fits.height, fits.scale),
            (213.0, 117.0, 375.0, 667.0, 1.0)
        );
        // Too tall: shrunk by the height.
        let tight = viewport_layout((800.0, 400.0), &phone, 1.0);
        assert!((tight.scale - 400.0 / 667.0).abs() < 1e-4);
        assert!((tight.height - 400.0).abs() < 1.0);
        // Zoom enlarges what has to fit.
        assert!(viewport_layout((800.0, 900.0), &phone, 2.0).scale < 1.0);
        // The toolbar and rails take their share.
        let device = device_viewport_layout((800.0, 900.0), &phone, 1.0);
        assert_eq!(
            device.y,
            DEVICE_TOOLBAR_HEIGHT + ((900.0 - 38.0 - 10.0 - 667.0) / 2.0_f32).round()
        );
        assert_eq!(
            device.x,
            VIEWPORT_RESIZE_RAIL + ((780.0 - 375.0) / 2.0_f32).round()
        );
    }

    #[test]
    fn appearance_asks_pages_for_a_scheme() {
        assert_eq!(emulated_color_scheme("dark"), "dark");
        assert_eq!(emulated_color_scheme("light"), "light");
        assert_eq!(emulated_color_scheme("system"), "");
    }

    #[test]
    fn configured_servers_come_first_and_keep_their_address() {
        let server = |host: &str, port: u16| crate::port_scanner::DiscoveredLocalServer {
            host: host.into(),
            port,
            url: format!("http://{host}:{port}/"),
            process_name: None,
            pid: None,
            terminal: None,
            agent: None,
        };
        let merged = merge_servers(
            &[
                server("127.0.0.1", 9000),
                server("localhost", 5173),
                server("127.0.0.1", 3000),
            ],
            &[
                "http://localhost:5173/app".into(),
                "ftp://localhost:3000".into(),
                "https://example.com".into(),
            ],
        );
        let ports: Vec<u16> = merged.iter().map(|s| s.server.port).collect();
        assert_eq!(ports, [5173, 3000, 9000]);
        assert!(merged[0].configured && !merged[1].configured);
        assert_eq!(merged[0].requested_url, "http://localhost:5173/app");
        assert_eq!(merged[1].requested_url, "http://127.0.0.1:3000/");
    }

    #[test]
    fn icons_are_named_for_what_they_are() {
        assert_eq!(
            sniff_image_extension(&[0x89, b'P', b'N', b'G', 1]),
            Some("png")
        );
        assert_eq!(sniff_image_extension(&[0, 0, 1, 0, 1, 0]), Some("ico"));
        assert_eq!(sniff_image_extension(b"<!doctype html><p>private"), None);
        assert_eq!(
            sniff_image_extension(b"<?xml version='1.0'?><svg xmlns=''/>"),
            Some("svg")
        );
        assert_eq!(
            url_origin("https://a.dev:8443/x?y").as_deref(),
            Some("https://a.dev:8443")
        );
        assert_eq!(url_origin("about:blank"), None);
    }

    #[test]
    fn a_recent_page_is_named_by_its_host_and_path() {
        assert_eq!(history_label("http://localhost:3000/"), "localhost:3000");
        assert_eq!(
            history_label("https://a.dev/docs/x?y=1#top"),
            "a.dev/docs/x?y=1#top"
        );
        assert_eq!(history_label("https://a.dev/?q=1"), "a.dev?q=1");
        assert_eq!(
            url_host("http://127.0.0.1:8080/x").as_deref(),
            Some("127.0.0.1:8080")
        );
    }

    #[test]
    fn history_dedupes_loopback_visits_and_keeps_the_stable_address() {
        let mut history = BrowserHistory::default();
        assert!(history.record_visit("p", "http://127.0.0.1:3000/", 10));
        assert!(history.record_visit("p", "http://localhost:3000/", 20));
        let entries = history.entries("p");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].last_visited_at, 20);
        assert!(history.record_visit("p", "https://example.com/a", 30));
        assert_eq!(history.entries("p")[0].url, "https://example.com/a");
        assert_eq!(history.entries("p").len(), 2);
        // Credentials never reach history.
        history.record_visit("p", "https://user:pw@example.org/", 40);
        assert_eq!(history.entries("p")[0].url, "https://example.org/");
        // Not a preview address.
        assert!(!history.record_visit("p", "file:///x", 50));
    }

    #[test]
    fn history_is_capped_per_project_and_in_projects() {
        let mut history = BrowserHistory::default();
        for i in 0..(HISTORY_MAX_ENTRIES_PER_PROJECT + 5) {
            history.record_visit("p", &format!("https://example.com/{i}"), i as i64);
        }
        assert_eq!(history.entries("p").len(), HISTORY_MAX_ENTRIES_PER_PROJECT);
        assert_eq!(
            history.entries("p")[0].url,
            format!(
                "https://example.com/{}",
                HISTORY_MAX_ENTRIES_PER_PROJECT + 4
            )
        );
        for i in 0..(HISTORY_MAX_PROJECTS + 3) {
            history.record_visit(&format!("proj-{i}"), "https://a.dev/", 1_000 + i as i64);
        }
        assert!(history.by_project.len() <= HISTORY_MAX_PROJECTS);
        assert!(
            history
                .by_project
                .contains_key(&format!("proj-{}", HISTORY_MAX_PROJECTS + 2))
        );
    }

    #[test]
    fn an_older_visit_slots_in_by_time() {
        let mut history = BrowserHistory::default();
        history.record_visit("p", "https://a.dev/", 100);
        history.record_visit("p", "https://b.dev/", 300);
        history.record_visit("p", "https://c.dev/", 200);
        let urls: Vec<&str> = history
            .entries("p")
            .iter()
            .map(|e| e.url.as_str())
            .collect();
        assert_eq!(urls, ["https://b.dev/", "https://c.dev/", "https://a.dev/"]);
    }

    #[test]
    fn titles_fill_and_remove_works() {
        let mut history = BrowserHistory::default();
        history.record_visit("p", "http://localhost:3000/app/", 1);
        assert!(history.set_title("p", "http://127.0.0.1:3000/app", " My app ", false));
        assert_eq!(history.entries("p")[0].title.as_deref(), Some("My app"));
        assert!(!history.set_title("p", "http://localhost:3000/app/", "Other", true));
        assert!(history.set_title("p", "http://localhost:3000/app/", "Other", false));
        assert!(!history.set_title("p", "http://localhost:3000/app/", "  ", false));
        assert!(history.remove_url("p", "http://localhost:3000/app/"));
        assert!(history.entries("p").is_empty());
        assert!(!history.remove_url("p", "http://localhost:3000/app/"));
    }
}
