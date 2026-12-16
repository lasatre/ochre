//! T3's browser profiles (`packages/contracts/src/browserProfile.ts`): separate cookies and
//! logins per profile, a built-in "Default" and a built-in "Incognito" that keeps nothing.

pub use ochre_wire::browser_profile::{
    BrowserProfile, DEFAULT_ID, ID_MAX_LENGTH, INCOGNITO_ID, MAX_COUNT, NAME_MAX_LENGTH,
    ProfileKind, built_in, create_with_id, data_dir, default_id, delete_data, find, is_built_in,
    migrate_legacy, prepare, resolve, resolve_requested, unique_name, valid_id,
};

/// A new profile of the user's own (`None` at the limit).
pub fn create(user: &[BrowserProfile], base_name: &str) -> Option<BrowserProfile> {
    create_with_id(user, base_name, format!("profile-{}", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
