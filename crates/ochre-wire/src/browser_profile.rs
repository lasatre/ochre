//! T3's browser profiles: the shape and the pure rules.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const NAME_MAX_LENGTH: usize = 48;
pub const ID_MAX_LENGTH: usize = 64;
/// How many profiles of the user's own there can be.
pub const MAX_COUNT: usize = 24;
pub const DEFAULT_ID: &str = "default";
pub const INCOGNITO_ID: &str = "incognito";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    #[default]
    Persistent,
    Incognito,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: ProfileKind,
}

impl BrowserProfile {
    pub fn incognito(&self) -> bool {
        self.kind == ProfileKind::Incognito
    }
}

pub fn built_in() -> [BrowserProfile; 2] {
    [
        BrowserProfile {
            id: DEFAULT_ID.to_owned(),
            name: "Default".to_owned(),
            kind: ProfileKind::Persistent,
        },
        BrowserProfile {
            id: INCOGNITO_ID.to_owned(),
            name: "Incognito".to_owned(),
            kind: ProfileKind::Incognito,
        },
    ]
}

pub fn is_built_in(id: &str) -> bool {
    id == DEFAULT_ID || id == INCOGNITO_ID
}

/// Whether an id may name a profile: control characters could collide with a client's cache
/// key delimiters.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && id.chars().count() <= ID_MAX_LENGTH
        && !id.chars().any(char::is_control)
}

/// The built-ins, then the user's profiles. An id that repeats is dropped, one that is not
/// valid is dropped, and only the built-in incognito id is ephemeral.
pub fn resolve(user: &[BrowserProfile]) -> Vec<BrowserProfile> {
    let mut resolved: Vec<BrowserProfile> = built_in().into();
    for profile in user {
        let name = profile.name.trim();
        if !valid_id(&profile.id) || name.is_empty() || resolved.iter().any(|p| p.id == profile.id)
        {
            continue;
        }
        resolved.push(BrowserProfile {
            id: profile.id.clone(),
            name: name.chars().take(NAME_MAX_LENGTH).collect(),
            kind: ProfileKind::Persistent,
        });
    }
    resolved
}

pub fn find<'a>(profiles: &'a [BrowserProfile], id: &str) -> Option<&'a BrowserProfile> {
    profiles.iter().find(|p| p.id == id)
}

/// The profile new tabs open in: the chosen default when it exists and keeps its data, else
/// "Default".
pub fn default_id(profiles: &[BrowserProfile], chosen: &str) -> String {
    find(profiles, chosen)
        .filter(|p| !p.incognito())
        .map_or_else(|| DEFAULT_ID.to_owned(), |p| p.id.clone())
}

/// An agent's `profileId`: an id or a name (any case). `Err` is T3's message for an unknown one.
pub fn resolve_requested(profiles: &[BrowserProfile], requested: &str) -> Result<String, String> {
    let wanted = requested.to_lowercase();
    find(profiles, requested)
        .or_else(|| profiles.iter().find(|p| p.name.to_lowercase() == wanted))
        .map(|p| p.id.clone())
        .ok_or_else(|| {
            format!(
                "No browser profile is named \"{requested}\". Use one of: {}.",
                profiles
                    .iter()
                    .map(|p| format!("{} (id {})", p.name, p.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

/// A name for a new profile that no profile has: `base`, then `base 2`, `base 3`...
pub fn unique_name(base: &str, profiles: &[BrowserProfile]) -> String {
    let taken = |name: &str| profiles.iter().any(|p| p.name == name);
    let mut name = base.to_owned();
    let mut n = 2;
    while taken(&name) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

/// A new profile of the user's own (`None` at the limit).
pub fn create_with_id(
    user: &[BrowserProfile],
    base_name: &str,
    id: String,
) -> Option<BrowserProfile> {
    if user.len() >= MAX_COUNT {
        return None;
    }
    let name = unique_name(base_name, &resolve(user));
    Some(BrowserProfile {
        id,
        name: name.chars().take(NAME_MAX_LENGTH).collect(),
        kind: ProfileKind::Persistent,
    })
}

/// A profile's data folder, under `<browser>/profiles`. Ids that are not plain file names are
/// hex-encoded, so no id can name another folder.
pub fn data_dir(browser: &Path, id: &str) -> PathBuf {
    let plain = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !id.starts_with("x-");
    let folder = if plain {
        id.to_owned()
    } else {
        let hex: String = id.bytes().map(|b| format!("{b:02x}")).collect();
        format!("x-{}", &hex[..hex.len().min(120)])
    };
    browser.join("profiles").join(folder)
}

/// Moves the folder the browser had before profiles (`<browser>/default`) to where the default
/// profile lives now. Run before any page opens.
pub fn migrate_legacy(browser: &Path) {
    let old = browser.join("default");
    let new = data_dir(browser, DEFAULT_ID);
    if old.is_dir() && !new.exists() {
        if let Some(parent) = new.parent() {
            std::fs::create_dir_all(parent).unwrap_or_default();
        }
        std::fs::rename(&old, &new).unwrap_or_default();
    }
}

/// Before the first page opens: moves the folder from before profiles to the default profile's
/// place and clears what a closed Incognito left in its folder.
pub fn prepare(browser: &Path) {
    migrate_legacy(browser);
    std::fs::remove_dir_all(data_dir(browser, INCOGNITO_ID)).unwrap_or_default();
}

/// Deletes a profile's data folder, trying again while the browser still holds files (it
/// takes a moment to let go after its pages close). Runs on its own thread.
pub fn delete_data(dir: PathBuf, done: impl FnOnce(bool) + Send + 'static) {
    std::thread::spawn(move || {
        for attempt in 0..20 {
            if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                done(true);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250 + 50 * attempt));
        }
        done(false);
    });
}
