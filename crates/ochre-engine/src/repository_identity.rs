//! What a project's `.git/config` says about where its repository comes from, made safe to tell
//! other computers. Only files are read: every window that connects asks for all projects at once.

use std::collections::BTreeMap;
use std::path::Path;

use ochre_core::ProjectId;
pub use ochre_wire::repository_identity::RepositoryIdentity;

use crate::ochre::Ochre;
use crate::ochre::remote_key;

impl Ochre {
    /// The projects that are in a repository with a remote on some host.
    pub fn repository_identities(&self) -> BTreeMap<ProjectId, RepositoryIdentity> {
        let projects = self.list_projects().into_iter();
        projects
            .filter_map(|p| Some((p.id, identity_of(Path::new(&p.root))?)))
            .collect()
    }
}

fn identity_of(root: &Path) -> Option<RepositoryIdentity> {
    let (top, config) = root
        .ancestors()
        .find_map(|dir| Some((dir, crate::agent_sessions::repository_config(dir)?)))?;
    let inside = root.strip_prefix(top).ok()?;
    let path: Vec<_> = inside.iter().map(|part| part.to_string_lossy()).collect();
    let mut identity = of_remote(&remote_key::parse_origin_url(&config)?)?;
    identity.path = path.join("/");
    Some(identity)
}

/// `None` for a remote that names no host: a folder means something else on every computer.
fn of_remote(remote: &str) -> Option<RepositoryIdentity> {
    let url = without_login(remote.trim())?;
    let bare = url.split_once("://").map_or(&*url, |(_, rest)| rest);
    let deep = bare.trim_end_matches('/').matches('/').count() > usize::from(bare != url);
    let key = match remote_key::parse_remote(&url, false) {
        Some(_) if deep => remote_key::repository_key_from_remote(&url),
        // One name after the host, as on a server at home.
        _ => {
            let bare = bare
                .rsplit('@')
                .next()?
                .replacen(':', "/", 1)
                .replace("//", "/");
            let bare = bare.trim_end_matches('/').to_lowercase();
            bare.strip_suffix(".git").unwrap_or(&bare).to_owned()
        }
    };
    let name = remote_key::repository_path_from_remote(Some(&url));
    Some(RepositoryIdentity {
        key,
        path: String::new(),
        name: name.filter(|name| !name.is_empty()),
        url: Some(url),
    })
}

/// The address without who signs in. `git` stays: it is the login every forge gives everybody.
fn without_login(remote: &str) -> Option<String> {
    let shared = |login: &str| match login.split(':').next() {
        Some("git") => "git@",
        _ => "",
    };
    let clean = if let Some((scheme, rest)) = remote.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let ssh = scheme == "ssh";
        if !ssh && !["https", "http", "git"].contains(&&*scheme) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let (login, host) = authority.rsplit_once('@').unwrap_or(("", authority));
        let login = if ssh { shared(login) } else { "" };
        let path = path.split(['?', '#']).next()?;
        if host.is_empty() || path.trim_matches('/').is_empty() {
            return None;
        }
        format!("{scheme}://{login}{host}/{path}")
    } else {
        let (start, path) = remote.split_once(':')?;
        let (login, host) = start.rsplit_once('@').unwrap_or(("", start));
        // A folder, a drive, or `helper::address`.
        if start.contains(['/', '\\']) || host.len() < 2 || path.starts_with(':') {
            return None;
        }
        if path.trim_matches('/').is_empty() {
            return None;
        }
        format!("{}{host}:{path}", shared(login))
    };
    // A password with a slash in it ends up in the path.
    let rest = clean.strip_prefix("ssh://git@").unwrap_or(&clean);
    let rest = rest.strip_prefix("git@").unwrap_or(rest);
    (!rest.contains('@') && !rest.to_ascii_lowercase().contains("%40")).then_some(clean)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    fn key(remote: &str) -> Option<String> {
        of_remote(remote).map(|r| r.key)
    }

    #[test]
    fn every_way_to_write_a_remote_is_the_same_repository() {
        for remote in [
            "git@github.com:Acme/App.git",
            "ssh://git@github.com/acme/app",
            "ssh://git@github.com:22/acme/app.git",
            "https://github.com/acme/app.git",
            "https://github.com/Acme/App/",
        ] {
            assert_eq!(
                key(remote).as_deref(),
                Some("github.com/acme/app"),
                "{remote}"
            );
        }
        assert_eq!(key("ada@nas:app.git"), key("ssh://nas/app"));
        assert_ne!(
            key("git@github.com:ada/app.git"),
            key("git@github.com:acme/app.git")
        );
        for local in [
            "../app",
            "/srv/app.git",
            "C:\\work\\app",
            "C:/work/app",
            "file:///srv/app",
            ".",
        ] {
            assert_eq!(key(local), None, "{local}");
        }
    }

    #[test]
    fn a_login_never_leaves_the_host() {
        for remote in [
            "https://ada:s3cret@github.com/acme/app.git",
            "https://s3cret@github.com/acme/app.git?token=s3cret#s3cret",
            "ssh://ada:s3cret@github.com/acme/app.git",
            "ada@github.com:acme/app.git",
            "https://ada:s3/cret@github.com/acme/app.git",
            "https://ada:s3@cret@github.com/acme/app.git",
            "ada@nas:app.git",
            "ssh://ada@nas/app.git",
            "ext::ssh ada@nas s3cret",
            "ftp://ada:s3cret@nas/app.git",
        ] {
            let told = serde_json::to_string(&of_remote(remote)).unwrap();
            for secret in ["ada", "s3", "cret"] {
                assert!(!told.contains(secret), "{remote}: {told}");
            }
        }
        let told = of_remote("https://ada:s3cret@github.com/Acme/App.git").unwrap();
        assert_eq!(told.url.as_deref(), Some("https://github.com/Acme/App.git"));
        assert_eq!(told.name.as_deref(), Some("Acme/App"));
        let told = of_remote("git@github.com:Acme/App.git").unwrap();
        assert_eq!(told.url.as_deref(), Some("git@github.com:Acme/App.git"));
    }

    #[test]
    fn a_folder_of_a_repository_says_where_in_it_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("mono");
        let app = top.join("packages").join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(top.join(".git")).unwrap();
        let config = top.join(".git").join("config");
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@git.test:a/mono.git\n",
        )
        .unwrap();
        assert_eq!(identity_of(&top).unwrap().path, "");
        let inner = identity_of(&app).unwrap();
        assert_eq!(
            (&*inner.key, &*inner.path),
            ("git.test/a/mono", "packages/app")
        );
        std::fs::write(&config, "[core]\n").unwrap();
        assert_eq!(identity_of(&app), None);
    }
}
