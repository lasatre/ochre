//! T3's Open VSX theme search and install (`apps/web/src/openVsxThemes.ts`): search the
//! registry's themes, check each hit (a supported license, a theme contribution, a package under
//! 20 MiB), and import a hit's color themes from its `.vsix` after its SHA-256 matches.
//!
//! Every address the registry hands back must be on the registry's own origin. The base address
//! is a parameter (`OCHRE_OPEN_VSX_URL` in the environment) so tests talk to a local server and
//! never to the real registry.

use std::io::Read;
use std::time::Duration;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use super::vscode;
use super::{Collection, Theme};

/// The registry.
pub const DEFAULT_BASE: &str = "https://open-vsx.org";
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const PACKAGE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_VSIX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SEARCH_BYTES: u64 = 512 * 1024;
const MAX_DETAIL_BYTES: u64 = 256 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_THEME_BYTES: u64 = 256 * 1024;
const MAX_ZIP_ENTRIES: usize = 5_000;
const MAX_UNCOMPRESSED_BYTES: u64 = 100 * 1024 * 1024;
const MAX_COMPRESSION_RATIO: u64 = 200;
const MAX_THEMES_PER_EXTENSION: usize = 40;
const MAX_INCLUDE_DEPTH: usize = 8;
const MAX_PACKAGE_PATH_LENGTH: usize = 1_024;
const MAX_COLOR_VALUE_LENGTH: usize = 128;
const MAX_RESOLVED_THEME_FILES: usize = MAX_THEMES_PER_EXTENSION * MAX_INCLUDE_DEPTH;
const SEARCH_SIZE: usize = 16;
const RESULTS: usize = 8;

const SUPPORTED_LICENSES: [&str; 9] = [
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MPL-2.0",
    "Unlicense",
];

/// The workbench colors the theme importer reads (T3's `USED_WORKBENCH_COLORS`); the rest are
/// dropped before a theme is parsed.
const USED_WORKBENCH_COLORS: [&str; 45] = [
    "activityBar.background",
    "activityBarBadge.background",
    "badge.background",
    "button.background",
    "button.foreground",
    "contrastBorder",
    "descriptionForeground",
    "disabledForeground",
    "dropdown.background",
    "dropdown.border",
    "editor.background",
    "editor.foreground",
    "editor.findMatchBackground",
    "editor.findMatchForeground",
    "editor.findMatchHighlightBackground",
    "editor.findMatchHighlightForeground",
    "editor.selectionBackground",
    "editorCursor.foreground",
    "editorError.foreground",
    "editorGroup.border",
    "editorPane.background",
    "editorWarning.foreground",
    "editorWidget.background",
    "errorForeground",
    "focusBorder",
    "foreground",
    "input.border",
    "input.placeholderForeground",
    "list.activeSelectionBackground",
    "list.hoverBackground",
    "list.inactiveSelectionBackground",
    "menu.background",
    "panel.background",
    "panel.border",
    "progressBar.background",
    "quickInput.background",
    "scrollbarSlider.background",
    "sideBar.background",
    "sideBar.border",
    "sideBar.foreground",
    "terminal.background",
    "terminal.foreground",
    "terminal.selectionBackground",
    "terminalCursor.foreground",
    "textCodeBlock.background",
];

/// `textLink.foreground` completes T3's list; kept apart so the array above stays a fixed size.
const EXTRA_COLOR: &str = "textLink.foreground";

/// The registry address in use: `OCHRE_OPEN_VSX_URL`, else Open VSX.
pub fn base_url() -> String {
    std::env::var("OCHRE_OPEN_VSX_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BASE.to_owned())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    DownloadCount,
    Rating,
    Timestamp,
    Relevance,
}

impl Sort {
    fn param(self) -> &'static str {
        match self {
            Self::DownloadCount => "downloadCount",
            Self::Rating => "rating",
            Self::Timestamp => "timestamp",
            Self::Relevance => "relevance",
        }
    }
}

/// One theme extension that passed the checks (T3's `OpenVsxThemeExtension`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub id: String,
    pub collection_id: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub download_count: u64,
    pub icon_url: Option<String>,
    pub source_url: Option<String>,
    pub manifest_url: String,
    pub sha256_url: String,
    pub vsix_url: String,
    pub version: String,
    pub license: String,
}

// ---- small helpers ---------------------------------------------------------------------------

fn short_hash(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn theme_id(extension_id: &str, source: &str) -> String {
    format!(
        "ovx-theme-{}",
        short_hash(&format!("{extension_id}:{source}"))
    )
}

fn collection_id(extension_id: &str) -> String {
    let normalized = format!("open-vsx:{}", extension_id.to_lowercase());
    let ok = normalized.len() <= 128
        && normalized
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && normalized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-'));
    if ok {
        normalized
    } else {
        format!("open-vsx:{}", short_hash(extension_id))
    }
}

/// A registry address on the registry's own origin; anything else is refused.
fn trusted(base: &Url, value: Option<&Value>) -> Option<String> {
    let url = Url::parse(value?.as_str()?).ok()?;
    (url.scheme() == base.scheme()
        && url.host_str().map(str::to_lowercase) == base.host_str().map(str::to_lowercase)
        && url.port_or_known_default() == base.port_or_known_default())
    .then(|| url.to_string())
}

/// A source link for the card: any public https address without credentials.
fn public_source(value: Option<&Value>) -> Option<String> {
    let raw = match value? {
        Value::String(s) => s.as_str(),
        Value::Object(o) => o.get("url")?.as_str()?,
        _ => return None,
    };
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Reads `url` into memory, refusing more than `limit` bytes.
fn get(url: &str, limit: u64, timeout: Duration, too_large: &str) -> Result<Vec<u8>, String> {
    let mut response = agent(timeout).get(url).call().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    if response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > limit)
    {
        return Err(too_large.to_owned());
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(too_large.to_owned());
    }
    Ok(bytes)
}

fn get_json(url: &str, limit: u64, too_large: &str) -> Result<Value, String> {
    let bytes = get(url, limit, SEARCH_TIMEOUT, too_large)?;
    serde_json::from_slice(&bytes).map_err(|_| "Open VSX returned an unreadable response.".into())
}

fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn theme_contributions(manifest: &Value) -> Vec<&Map<String, Value>> {
    manifest
        .get("contributes")
        .and_then(|c| c.get("themes"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn license_matches(manifest: &Value, license: &str) -> bool {
    manifest
        .get("license")
        .and_then(Value::as_str)
        .is_some_and(|l| l.trim().eq_ignore_ascii_case(license))
}

fn extension_from_detail(base: &Url, value: &Value) -> Result<Option<Extension>, String> {
    let malformed = || "Open VSX returned malformed theme details.".to_owned();
    let files = value
        .get("files")
        .filter(|f| f.is_object())
        .ok_or_else(malformed)?;
    let namespace = text_of(value, "namespace");
    let name = text_of(value, "name");
    let version = text_of(value, "version");
    let license = text_of(value, "license");
    let manifest_url = trusted(base, files.get("manifest"));
    let sha256_url = trusted(base, files.get("sha256"));
    let vsix_url = trusted(base, files.get("download"));
    let (Some(manifest_url), Some(sha256_url), Some(vsix_url)) =
        (manifest_url, sha256_url, vsix_url)
    else {
        return Err(malformed());
    };
    if namespace.is_empty() || name.is_empty() || version.is_empty() {
        return Err(malformed());
    }
    if !SUPPORTED_LICENSES.contains(&license) {
        return Ok(None);
    }
    let id = format!("{namespace}.{name}");
    let display = Some(text_of(value, "displayName"))
        .filter(|d| !d.is_empty())
        .unwrap_or(name);
    Ok(Some(Extension {
        collection_id: collection_id(&id),
        id,
        name: display.to_owned(),
        publisher: namespace.to_owned(),
        description: text_of(value, "description").to_owned(),
        download_count: value
            .get("downloadCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        icon_url: trusted(base, files.get("icon")),
        source_url: public_source(value.get("repository"))
            .or_else(|| public_source(value.get("homepage")))
            .or_else(|| public_source(value.get("url"))),
        manifest_url,
        sha256_url,
        vsix_url,
        version: version.to_owned(),
        license: license.to_owned(),
    }))
}

// ---- search ----------------------------------------------------------------------------------

/// Searches the registry's themes: the sixteen best hits are looked at, those with a supported
/// license, a theme contribution and a small enough package are kept, at most eight.
pub fn search(base: &str, query: &str, sort: Sort) -> Result<Vec<Extension>, String> {
    let text = query.trim();
    if text.is_empty() {
        return Ok(vec![]);
    }
    let base_url = Url::parse(base).map_err(|e| e.to_string())?;
    let mut url = base_url.join("/api/-/search").map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("query", text)
        .append_pair("category", "Themes")
        .append_pair("sortBy", sort.param())
        .append_pair("sortOrder", "desc")
        .append_pair("size", &SEARCH_SIZE.to_string());
    let found = get_json(
        url.as_str(),
        MAX_SEARCH_BYTES,
        "Open VSX returned an unexpectedly large response.",
    )
    .map_err(|e| {
        if e.starts_with("HTTP ") {
            "Open VSX search is unavailable right now.".to_owned()
        } else {
            e
        }
    })?;
    let hits = found
        .get("extensions")
        .and_then(Value::as_array)
        .ok_or("Open VSX returned an unreadable search response.")?;
    let identities: Vec<(String, String)> = hits
        .iter()
        .filter_map(|hit| {
            let (ns, name) = (text_of_raw(hit, "namespace"), text_of_raw(hit, "name"));
            (!ns.is_empty() && !name.is_empty()).then(|| (ns.to_owned(), name.to_owned()))
        })
        .take(SEARCH_SIZE)
        .collect();
    let details: Vec<Result<Option<Extension>, String>> = std::thread::scope(|scope| {
        let workers: Vec<_> = identities
            .iter()
            .map(|(ns, name)| {
                let base_url = &base_url;
                scope.spawn(move || check_one(base_url, ns, name))
            })
            .collect();
        workers
            .into_iter()
            .map(|w| {
                w.join()
                    .unwrap_or_else(|_| Err("Open VSX theme details are unavailable.".into()))
            })
            .collect()
    });
    if !identities.is_empty() && details.iter().all(Result::is_err) {
        return Err("Open VSX theme details are unavailable right now.".into());
    }
    Ok(details
        .into_iter()
        .filter_map(|d| d.ok().flatten())
        .take(RESULTS)
        .collect())
}

fn text_of_raw<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// One hit: its details, its manifest (theme contributions, matching license) and its package
/// size.
fn check_one(base: &Url, namespace: &str, name: &str) -> Result<Option<Extension>, String> {
    let detail_url = base
        .join(&format!(
            "/api/{}/{}",
            urlencode(namespace),
            urlencode(name)
        ))
        .map_err(|e| e.to_string())?;
    let detail = get_json(
        detail_url.as_str(),
        MAX_DETAIL_BYTES,
        "Open VSX returned an unexpectedly large detail response.",
    )?;
    let Some(extension) = extension_from_detail(base, &detail)? else {
        return Ok(None);
    };
    let manifest = get(
        &extension.manifest_url,
        MAX_MANIFEST_BYTES,
        SEARCH_TIMEOUT,
        "Open VSX returned an unexpectedly large manifest.",
    )?;
    let head = agent(SEARCH_TIMEOUT)
        .head(&extension.vsix_url)
        .call()
        .map_err(|e| e.to_string())?;
    if !head.status().is_success() {
        return Ok(None);
    }
    if head
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_VSIX_BYTES)
    {
        return Ok(None);
    }
    let manifest = vscode::parse_jsonc(&String::from_utf8_lossy(&manifest))
        .filter(Value::is_object)
        .ok_or("Extension manifest is not valid JSON.")?;
    Ok((!theme_contributions(&manifest).is_empty()
        && license_matches(&manifest, &extension.license))
    .then_some(extension))
}

fn urlencode(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

/// An extension's icon bytes, from the registry's own origin only; `None` when it cannot be read.
pub fn fetch_icon(base: &str, icon_url: &str) -> Option<Vec<u8>> {
    let base = Url::parse(base).ok()?;
    let allowed = trusted(&base, Some(&Value::String(icon_url.to_owned())))?;
    get(&allowed, 256 * 1024, SEARCH_TIMEOUT, "icon too large").ok()
}

// ---- reading the package ---------------------------------------------------------------------

struct Entry {
    name: String,
    method: u16,
    compressed: u64,
    uncompressed: u64,
    offset: u64,
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

const BAD_DIRECTORY: &str = "That extension package has an invalid ZIP directory.";

/// The central directory, checked against T3's limits before anything is unpacked.
fn directory(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let minimum = bytes.len().saturating_sub(65_557);
    let mut end = bytes.len().checked_sub(22);
    while let Some(at) = end {
        if at < minimum {
            end = None;
            break;
        }
        let comment = le16(bytes, at + 20).unwrap_or(0) as usize;
        if le32(bytes, at) == Some(0x0605_4b50) && at + 22 + comment == bytes.len() {
            break;
        }
        end = at.checked_sub(1);
    }
    let end = end.ok_or("That extension package has no ZIP directory.")?;
    let size = le32(bytes, end + 12).ok_or(BAD_DIRECTORY)? as usize;
    let start = le32(bytes, end + 16).ok_or(BAD_DIRECTORY)? as usize;
    if start + size != end || start + size > bytes.len() {
        return Err(BAD_DIRECTORY.into());
    }
    let mut entries = Vec::new();
    let (mut at, mut total) = (start, 0u64);
    while at < start + size {
        if at + 46 > start + size || le32(bytes, at) != Some(0x0201_4b50) {
            return Err(BAD_DIRECTORY.into());
        }
        if entries.len() >= MAX_ZIP_ENTRIES {
            return Err("That extension package has too many files.".into());
        }
        let (compressed, uncompressed) = (
            le32(bytes, at + 20).ok_or(BAD_DIRECTORY)?,
            le32(bytes, at + 24).ok_or(BAD_DIRECTORY)?,
        );
        if compressed == u32::MAX || uncompressed == u32::MAX {
            return Err("That extension package has unsupported ZIP64 metadata.".into());
        }
        total += u64::from(uncompressed);
        if total > MAX_UNCOMPRESSED_BYTES {
            return Err("That extension package expands beyond the safe import limit.".into());
        }
        if uncompressed > 0
            && (compressed == 0
                || u64::from(uncompressed) / u64::from(compressed) > MAX_COMPRESSION_RATIO)
        {
            return Err("That extension package has an unsafe compression ratio.".into());
        }
        let (name_len, extra, comment) = (
            le16(bytes, at + 28).ok_or(BAD_DIRECTORY)? as usize,
            le16(bytes, at + 30).ok_or(BAD_DIRECTORY)? as usize,
            le16(bytes, at + 32).ok_or(BAD_DIRECTORY)? as usize,
        );
        let name = bytes
            .get(at + 46..at + 46 + name_len)
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .ok_or(BAD_DIRECTORY)?;
        normalize_path(&name, "extension/")?;
        entries.push(Entry {
            name,
            method: le16(bytes, at + 10).ok_or(BAD_DIRECTORY)?,
            compressed: u64::from(compressed),
            uncompressed: u64::from(uncompressed),
            offset: u64::from(le32(bytes, at + 42).ok_or(BAD_DIRECTORY)?),
        });
        at += 46 + name_len + extra + comment;
    }
    if at != start + size {
        return Err(BAD_DIRECTORY.into());
    }
    Ok(entries)
}

/// The text of one file of the package, at most `MAX_THEME_BYTES`.
fn read_text(bytes: &[u8], entries: &[Entry], path: &str, what: &str) -> Result<String, String> {
    let entry = entries
        .iter()
        .find(|e| e.name == path)
        .ok_or_else(|| format!("{what} is missing from the extension package."))?;
    if entry.uncompressed > MAX_THEME_BYTES {
        return Err(format!("{what} is too large."));
    }
    let at = entry.offset as usize;
    if le32(bytes, at) != Some(0x0403_4b50) {
        return Err(format!("{what} has unreadable size metadata."));
    }
    let skip = 30
        + le16(bytes, at + 26).ok_or("unreadable")? as usize
        + le16(bytes, at + 28).ok_or("unreadable")? as usize;
    let data = bytes
        .get(at + skip..at + skip + entry.compressed as usize)
        .ok_or_else(|| format!("{what} has unreadable size metadata."))?;
    let mut out = Vec::new();
    match entry.method {
        0 => out.extend_from_slice(data),
        8 => {
            flate2::read::DeflateDecoder::new(data)
                .take(MAX_THEME_BYTES + 1)
                .read_to_end(&mut out)
                .map_err(|_| format!("{what} could not be read."))?;
        }
        _ => return Err(format!("{what} uses an unsupported compression.")),
    }
    if out.len() as u64 > MAX_THEME_BYTES {
        return Err(format!("{what} is too large."));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// T3's `normalizePackagePath`: a path inside `extension/`, resolved against the file that names
/// it; nothing may climb out of the package.
fn normalize_path(path: &str, relative_to: &str) -> Result<String, String> {
    if path.len() > MAX_PACKAGE_PATH_LENGTH
        || path.contains('\0')
        || path.starts_with('/')
        || path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err("Theme path is not a safe relative package path.".into());
    }
    let mut segments: Vec<&str> = relative_to.split('/').collect();
    segments.pop();
    let normalized = path.replace('\\', "/");
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.len() <= 1 {
                    return Err("Theme path escapes the extension package.".into());
                }
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    if segments.first() != Some(&"extension") {
        segments.insert(0, "extension");
    }
    Ok(segments.join("/"))
}

fn sanitize(value: &Value) -> Value {
    let mut colors = Map::new();
    if let Some(found) = value.get("colors").and_then(Value::as_object) {
        for (key, color) in found {
            if (USED_WORKBENCH_COLORS.contains(&key.as_str()) || key == EXTRA_COLOR)
                && color
                    .as_str()
                    .is_some_and(|c| c.len() <= MAX_COLOR_VALUE_LENGTH)
            {
                colors.insert(key.clone(), color.clone());
            }
        }
    }
    let mut out = Map::new();
    if let Some(include) = value.get("include").and_then(Value::as_str) {
        out.insert("include".into(), Value::String(include.to_owned()));
    }
    out.insert("colors".into(), Value::Object(colors));
    Value::Object(out)
}

struct Package<'a> {
    bytes: &'a [u8],
    entries: &'a [Entry],
    cache: std::collections::HashMap<String, Value>,
    files: usize,
}

impl Package<'_> {
    /// A theme file with its `include` chain merged in (the including file's colors win).
    fn theme(&mut self, path: &str, ancestors: &[String]) -> Result<Value, String> {
        if ancestors.len() >= MAX_INCLUDE_DEPTH {
            return Err("Theme includes are nested too deeply.".into());
        }
        if ancestors.iter().any(|a| a == path) {
            return Err("Theme includes contain a cycle.".into());
        }
        if let Some(found) = self.cache.get(path) {
            return Ok(found.clone());
        }
        self.files += 1;
        if self.files > MAX_RESOLVED_THEME_FILES {
            return Err("That extension references too many theme files.".into());
        }
        let text = read_text(self.bytes, self.entries, path, path)?;
        let value = vscode::parse_jsonc(&text)
            .filter(Value::is_object)
            .map(|v| sanitize(&v))
            .ok_or_else(|| format!("{path} is not valid JSON."))?;
        let resolved = match value.get("include").and_then(Value::as_str) {
            None => value,
            Some(include) => {
                let include = normalize_path(include, path)?;
                let mut next = ancestors.to_vec();
                next.push(path.to_owned());
                let base = self.theme(&include, &next)?;
                let mut colors = base
                    .get("colors")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(own) = value.get("colors").and_then(Value::as_object) {
                    colors.extend(own.clone());
                }
                let mut merged = base.as_object().cloned().unwrap_or_default();
                merged.extend(value.as_object().cloned().unwrap_or_default());
                merged.insert("colors".into(), Value::Object(colors));
                Value::Object(merged)
            }
        };
        self.cache.insert(path.to_owned(), resolved.clone());
        Ok(resolved)
    }
}

fn ui_type(ui_theme: Option<&Value>) -> Option<&'static str> {
    match ui_theme?.as_str()? {
        "vs" => Some("light"),
        "vs-dark" => Some("dark"),
        "hc-black" => Some("hc-black"),
        "hc-light" => Some("hc-light"),
        _ => None,
    }
}

// ---- install ---------------------------------------------------------------------------------

/// The collection an extension installs as, and its themes.
#[derive(Debug)]
pub struct Imported {
    pub collection: Collection,
    pub themes: Vec<Theme>,
}

/// Downloads an extension and turns its color themes into Ochre themes. Nothing is stored here.
pub fn import(extension: &Extension) -> Result<Imported, String> {
    let manifest_bytes = get(
        &extension.manifest_url,
        MAX_MANIFEST_BYTES,
        SEARCH_TIMEOUT,
        "That Open VSX extension manifest is too large.",
    )
    .map_err(|_| "That Open VSX extension has no readable manifest.".to_owned())?;
    let manifest = vscode::parse_jsonc(&String::from_utf8_lossy(&manifest_bytes))
        .filter(Value::is_object)
        .ok_or("Extension manifest is not valid JSON.")?;
    let advertised = theme_contributions(&manifest).len();
    if advertised == 0 {
        return Err("That extension does not contain color themes.".into());
    }
    if advertised > MAX_THEMES_PER_EXTENSION {
        return Err("That extension contains too many color themes to import safely.".into());
    }
    let package = get(
        &extension.vsix_url,
        MAX_VSIX_BYTES,
        PACKAGE_TIMEOUT,
        "That theme extension is too large to import safely.",
    )
    .map_err(|e| {
        if e.starts_with("HTTP ") {
            "That Open VSX theme could not be downloaded.".to_owned()
        } else {
            e
        }
    })?;
    let checksum = get(
        &extension.sha256_url,
        256,
        SEARCH_TIMEOUT,
        "That Open VSX checksum response is invalid.",
    )
    .map_err(|_| "That Open VSX theme has no readable checksum.".to_owned())?;
    let expected = String::from_utf8_lossy(&checksum)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("That Open VSX theme has an invalid checksum.".into());
    }
    let actual: String = Sha256::digest(&package)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err("That Open VSX theme failed its integrity check.".into());
    }
    let entries = directory(&package)?;
    let packaged = vscode::parse_jsonc(&read_text(
        &package,
        &entries,
        "extension/package.json",
        "Extension manifest",
    )?)
    .filter(Value::is_object)
    .ok_or("Extension manifest is not valid JSON.")?;
    let same = text_of_raw(&packaged, "publisher").eq_ignore_ascii_case(&extension.publisher)
        && format!(
            "{}.{}",
            text_of_raw(&packaged, "publisher"),
            text_of_raw(&packaged, "name")
        )
        .eq_ignore_ascii_case(&extension.id)
        && text_of_raw(&packaged, "version") == extension.version;
    if !same {
        return Err("That extension package does not match the selected Open VSX theme.".into());
    }
    if !license_matches(&packaged, &extension.license) {
        return Err("That extension package does not match its advertised license.".into());
    }
    let contributions = theme_contributions(&packaged);
    if contributions.is_empty() {
        return Err("That extension does not contain color themes.".into());
    }
    if contributions.len() > MAX_THEMES_PER_EXTENSION {
        return Err("That extension contains too many color themes to import safely.".into());
    }
    let mut files = Package {
        bytes: &package,
        entries: &entries,
        cache: Default::default(),
        files: 0,
    };
    let mut parsed: Vec<(Theme, String)> = Vec::new();
    for contribution in contributions {
        let mut value = Path::of(contribution.get("path"))
            .and_then(|path| files.theme(&path, &[]).map(|v| (path, v)))
            .map_err(|_| {
                "One or more color themes in that extension could not be imported safely."
                    .to_owned()
            })?;
        let label = contribution
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&extension.name);
        if let Some(obj) = value.1.as_object_mut() {
            obj.insert("displayName".into(), Value::String(label.to_owned()));
            if let Some(kind) = ui_type(contribution.get("uiTheme")) {
                obj.insert("type".into(), Value::String(kind.to_owned()));
            }
        }
        if !vscode::is_vscode(&value.1) {
            return Err(
                "One or more color themes in that extension could not be imported safely.".into(),
            );
        }
        let theme = vscode::parse_vscode(&value.1).map_err(|_| {
            "One or more color themes in that extension could not be imported safely.".to_owned()
        })?;
        parsed.push((theme, value.0));
    }
    if parsed.is_empty() {
        return Err("That extension has no compatible color themes.".into());
    }
    let paired = vscode::pair(parsed.into_iter().map(|(t, _)| t).collect());
    let collection = Collection {
        id: extension.collection_id.clone(),
        label: extension.name.chars().take(48).collect(),
    };
    let extension_id = extension.id.to_lowercase();
    let mut themes: Vec<Theme> = Vec::new();
    for theme in paired {
        let mut theme = theme;
        let mut n = 2;
        // Two themes under one label get numbered names (T3's `resolveThemeLabelCollisions`).
        while themes.iter().any(|t| t.label == theme.label) && n < 100 {
            theme = super::renamed(&theme, &vscode::truncate(&format!("{} {n}", theme.label)))?;
            n += 1;
        }
        let modes: Vec<&str> = theme.modes().iter().map(|m| m.as_str()).collect();
        theme.id = theme_id(
            &extension_id,
            &format!("{}:{}", theme.label, modes.join("+")),
        );
        theme.collection = Some(collection.clone());
        theme.built_in = false;
        themes.push(theme);
    }
    Ok(Imported { collection, themes })
}

/// A contribution's `path`, made package-relative.
struct Path;

impl Path {
    fn of(value: Option<&Value>) -> Result<String, String> {
        let raw = value
            .and_then(Value::as_str)
            .ok_or("theme path is missing")?;
        normalize_path(raw, "extension/")
    }
}

#[cfg(test)]
mod tests;
