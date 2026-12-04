//! T3's browser profiles (`packages/contracts/src/browserProfile.ts`): separate cookies and
//! logins per profile, a built-in "Default" and a built-in "Incognito" that keeps nothing.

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
pub fn create(user: &[BrowserProfile], base_name: &str) -> Option<BrowserProfile> {
    if user.len() >= MAX_COUNT {
        return None;
    }
    let name = unique_name(base_name, &resolve(user));
    Some(BrowserProfile {
        id: format!("profile-{}", uuid::Uuid::new_v4()),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, name: &str) -> BrowserProfile {
        BrowserProfile {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ProfileKind::Persistent,
        }
    }

    #[test]
    fn built_ins_come_first_and_cannot_be_shadowed() {
        let resolved = resolve(&[
            user("work", "Work"),
            user("default", "Mine"),
            BrowserProfile {
                id: "x".into(),
                name: "Sneaky".into(),
                kind: ProfileKind::Incognito,
            },
        ]);
        let ids: Vec<_> = resolved.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["default", "incognito", "work", "x"]);
        assert_eq!(resolved[0].name, "Default");
        assert!(resolved[1].incognito());
        // Only the built-in incognito id is ephemeral.
        assert!(!resolved[3].incognito());
    }

    #[test]
    fn invalid_profiles_are_dropped() {
        let resolved = resolve(&[
            user("", "Empty"),
            user("a\u{1}b", "Control"),
            user("ok", "   "),
            user("long", &"n".repeat(80)),
        ]);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[2].name.len(), NAME_MAX_LENGTH);
    }

    #[test]
    fn the_default_profile_cannot_be_incognito_or_missing() {
        let profiles = resolve(&[user("work", "Work")]);
        assert_eq!(default_id(&profiles, "work"), "work");
        assert_eq!(default_id(&profiles, "incognito"), "default");
        assert_eq!(default_id(&profiles, "gone"), "default");
    }

    #[test]
    fn an_agent_names_a_profile_by_id_or_by_name() {
        let profiles = resolve(&[user("profile-1", "Work")]);
        assert_eq!(
            resolve_requested(&profiles, "profile-1").as_deref(),
            Ok("profile-1")
        );
        assert_eq!(
            resolve_requested(&profiles, "work").as_deref(),
            Ok("profile-1")
        );
        assert_eq!(
            resolve_requested(&profiles, "INCOGNITO").as_deref(),
            Ok("incognito")
        );
        assert_eq!(
            resolve_requested(&profiles, "nope"),
            Err("No browser profile is named \"nope\". Use one of: Default (id default), Incognito (id incognito), Work (id profile-1).".to_owned())
        );
    }

    #[test]
    fn new_profiles_get_a_free_name_and_stop_at_the_limit() {
        let first = create(&[], "New profile").expect("room");
        assert_eq!(first.name, "New profile");
        assert!(first.id.starts_with("profile-"));
        let second = create(std::slice::from_ref(&first), "New profile").expect("room");
        assert_eq!(second.name, "New profile 2");
        let full: Vec<_> = (0..MAX_COUNT)
            .map(|n| user(&format!("p{n}"), &format!("P{n}")))
            .collect();
        assert!(create(&full, "More").is_none());
        // "Default" is taken by the built-in.
        assert_eq!(unique_name("Default", &resolve(&[])), "Default 2");
    }

    #[test]
    fn a_profile_folder_is_always_inside_profiles() {
        let browser = Path::new("b");
        assert_eq!(
            data_dir(browser, "default"),
            Path::new("b/profiles/default")
        );
        assert_eq!(
            data_dir(browser, "profile-1b2c"),
            Path::new("b/profiles/profile-1b2c")
        );
        let odd = data_dir(browser, "../evil/..");
        assert_eq!(odd.parent(), Some(Path::new("b/profiles")));
        assert!(
            odd.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("x-"))
        );
        assert_ne!(data_dir(browser, "a b"), data_dir(browser, "a_b"));
    }

    #[test]
    fn the_folder_from_before_profiles_becomes_the_default_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = dir.path().join("default");
        std::fs::create_dir_all(&old).expect("mkdir");
        std::fs::write(old.join("Cookies"), "jar").expect("write");
        migrate_legacy(dir.path());
        assert!(!old.exists());
        assert!(dir.path().join("profiles/default/Cookies").is_file());
        // A second run, and a default that already exists, change nothing.
        migrate_legacy(dir.path());
        assert!(dir.path().join("profiles/default/Cookies").is_file());
    }

    #[test]
    fn deleting_data_reports_when_it_is_gone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("profiles/work");
        std::fs::create_dir_all(&target).expect("mkdir");
        let (tx, rx) = std::sync::mpsc::channel();
        delete_data(target.clone(), move |ok| tx.send(ok).unwrap_or_default());
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
        assert!(!target.exists());
    }
}
