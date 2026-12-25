//! T3's secret store (`apps/server/src/auth/ServerSecretStore.ts`): one `<name>.bin` file per
//! secret under `<home>/secrets`, owner-only where the platform has modes. Like T3 it is not
//! encrypted; on Windows the user profile's permissions guard it.
//!
//! Settings keep a sensitive MCP value here and only `valueRedacted` in `settings.json`
//! (T3's `mcpServerSecrets.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::settings::Settings;
use crate::tools::{McpTransport, McpVar};

#[derive(Clone, Debug)]
pub struct SecretStore {
    dir: PathBuf,
}

pub use ochre_wire::secret_providers::encode;

impl SecretStore {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join("secrets"),
        }
    }

    /// Where the secrets live.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        if name.is_empty() || name.contains(['/', '\\', '\0']) || name.starts_with('.') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Refused secret \u{201c}{name}\u{201d}: a secret name cannot contain a path separator."
                ),
            ));
        }
        Ok(self.dir.join(format!("{name}.bin")))
    }

    pub fn get(&self, name: &str) -> io::Result<Option<String>> {
        match std::fs::read(self.path(name)?) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Written to a temporary file and renamed over, so a reader never sees half a secret.
    pub fn set(&self, name: &str, value: &str) -> io::Result<()> {
        let path = self.path(name)?;
        std::fs::create_dir_all(&self.dir)?;
        owner_only(&self.dir, 0o700);
        let tmp = self
            .dir
            .join(format!("{name}.bin.{}.tmp", uuid::Uuid::new_v4()));
        let written =
            write_private(&tmp, value.as_bytes()).and_then(|()| std::fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        match std::fs::remove_file(self.path(name)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Writes a file that only this user may read: on Unix it is made so, never open for a moment
/// first. On Windows the user's own folders are private already.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // One that was there keeps the mode it had.
    owner_only(path, 0o600);
    io::Write::write_all(&mut file, bytes)
}

#[cfg(unix)]
pub(crate) fn owner_only(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
pub(crate) fn owner_only(_: &Path, _: u32) {}

/// Who owns a server's secrets: the settings, or one project's own entry.
pub fn owner(project_id: Option<&str>) -> String {
    match project_id {
        Some(p) => format!("project-{}", encode(p)),
        None => "env".into(),
    }
}

/// T3's `mcpServerSecretName`.
pub fn mcp_name(owner: &str, server: &str, header: bool, variable: &str) -> String {
    format!(
        "mcp-{owner}-{}-{}-{}",
        encode(server),
        if header { "header" } else { "env" },
        encode(variable)
    )
}

/// Where the secret of a server's own OAuth client is kept (T3's `mcpServerOAuthSecretName`).
pub fn client_secret_name(owner: &str, server: &str) -> String {
    format!("mcp-{owner}-{}-oauth-client", encode(server))
}

/// Every MCP variable in the settings with the store name it would have.
fn each_var(settings: &mut Settings, mut f: impl FnMut(String, &str, &mut McpVar, bool)) {
    let mut visit = |owner: &str, server: &str, t: &mut McpTransport| {
        if let McpTransport::Http { oauth: Some(o), .. } = t
            && let Some(secret) = &mut o.client_secret
        {
            let name = client_secret_name(owner, server);
            let from = secret
                .stored_as
                .as_ref()
                .map_or_else(|| name.clone(), |(s, _)| client_secret_name(owner, s));
            f(name, &from, secret, false);
        }
        let (vars, header) = match t {
            McpTransport::Stdio { env, .. } => (env, false),
            McpTransport::Http { headers, .. } => (headers, true),
        };
        for v in vars {
            let name = mcp_name(owner, server, header, &v.name);
            let from = v
                .stored_as
                .as_ref()
                .map(|(s, var)| mcp_name(owner, s, header, var))
                .unwrap_or_else(|| name.clone());
            f(name, &from, v, header);
        }
    };
    let env = owner(None);
    for (server, s) in &mut settings.mcp_servers {
        visit(&env, server, &mut s.transport);
    }
    for (project, o) in &mut settings.project_overrides {
        let owner = owner(Some(project));
        for (server, s) in &mut o.mcp_servers {
            if let Some(t) = &mut s.transport {
                visit(&owner, server, t);
            }
        }
    }
}

/// The names of the secrets the settings keep.
pub fn kept(settings: &Settings) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    each_var(&mut settings.clone(), |name, _, v, _| {
        if v.sensitive && v.value_redacted {
            out.insert(name);
        }
    });
    out
}

/// What a settings save does to the store (T3's `planMcpServerSecrets`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// A typed value, or a kept one copied under a new server or variable name.
    pub writes: Vec<(String, Write)>,
    /// Stored secrets the new settings no longer keep.
    pub removes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Write {
    Value(String),
    CopyOf(String),
}

/// Moves each typed sensitive value out of `next` into the plan and marks it redacted; a
/// redacted value under a new name is copied; a value no longer kept is removed.
pub fn plan(before: &Settings, next: &mut Settings) -> Plan {
    let mut plan = Plan::default();
    let had = kept(before);
    each_var(next, |name, from, v, _| {
        v.stored_as = None;
        if !v.sensitive {
            v.value_redacted = false;
            return;
        }
        if !v.value.is_empty() {
            plan.writes
                .push((name, Write::Value(std::mem::take(&mut v.value))));
            v.value_redacted = true;
        } else if v.value_redacted && from != name {
            if had.contains(from) {
                plan.writes.push((name, Write::CopyOf(from.to_owned())));
            } else {
                v.value_redacted = false;
            }
        }
    });
    let keep = kept(next);
    plan.removes = had.difference(&keep).cloned().collect();
    plan
}

impl Plan {
    /// Writes and copies, reading every copy's source first so swapped names work. Returns what
    /// each target held, for [`Plan::undo`].
    pub fn apply(&self, store: &SecretStore) -> io::Result<Vec<(String, Option<String>)>> {
        let mut values = BTreeMap::new();
        for (name, w) in &self.writes {
            let value = match w {
                Write::Value(v) => Some(v.clone()),
                Write::CopyOf(from) => store.get(from)?,
            };
            values.insert(name.clone(), value);
        }
        let mut undo = vec![];
        for (name, value) in values {
            let previous = store.get(&name)?;
            let done = match &value {
                Some(v) => store.set(&name, v),
                None => store.remove(&name),
            };
            if let Err(e) = done {
                Self::undo(store, undo);
                return Err(e);
            }
            undo.push((name, previous));
        }
        Ok(undo)
    }

    pub fn undo(store: &SecretStore, undo: Vec<(String, Option<String>)>) {
        for (name, previous) in undo.into_iter().rev() {
            let _ = match previous {
                Some(v) => store.set(&name, &v),
                None => store.remove(&name),
            };
        }
    }

    pub fn finish(&self, store: &SecretStore) {
        for name in &self.removes {
            if let Err(e) = store.remove(name) {
                tracing::warn!(error = %e, "could not remove a secret the settings dropped");
            }
        }
    }
}

/// A redacted value whose secret is gone is forgotten (T3's `forgetMissingMcpServerSecrets`);
/// true when anything changed.
pub fn forget_missing(settings: &mut Settings, store: &SecretStore) -> bool {
    let mut changed = false;
    each_var(settings, |name, _, v, _| {
        if v.sensitive && v.value_redacted && !matches!(store.get(&name), Ok(Some(_))) {
            v.value_redacted = false;
            changed = true;
        }
    });
    if changed {
        tracing::warn!("MCP server secrets missing from the secret store");
    }
    changed
}

/// The value a session gets for a redacted variable: its stored secret; `None` leaves the
/// variable out rather than sending it empty.
pub fn materialize(
    transport: &McpTransport,
    owner: &str,
    server: &str,
    secret: &dyn Fn(&str) -> Option<String>,
) -> McpTransport {
    let filled = |v: &McpVar, name: String| -> Option<McpVar> {
        if !(v.sensitive && v.value_redacted && v.value.is_empty()) {
            return Some(v.clone());
        }
        secret(&name).map(|value| McpVar {
            value,
            value_redacted: false,
            ..v.clone()
        })
    };
    let fill = |vars: &[McpVar], header: bool| -> Vec<McpVar> {
        vars.iter()
            .filter_map(|v| filled(v, mcp_name(owner, server, header, &v.name)))
            .collect()
    };
    match transport {
        McpTransport::Stdio { command, args, env } => McpTransport::Stdio {
            command: command.clone(),
            args: args.clone(),
            env: fill(env, false),
        },
        McpTransport::Http {
            url,
            headers,
            oauth,
        } => McpTransport::Http {
            url: url.clone(),
            headers: fill(headers, true),
            oauth: oauth.as_ref().map(|o| crate::tools::McpOAuth {
                client_id: o.client_id.clone(),
                client_secret: o
                    .client_secret
                    .as_ref()
                    .and_then(|s| filled(s, client_secret_name(owner, server))),
            }),
        },
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::tools::McpServer;

    fn var(name: &str, value: &str, sensitive: bool) -> McpVar {
        McpVar {
            name: name.into(),
            value: value.into(),
            sensitive,
            ..Default::default()
        }
    }

    fn with(server: &str, vars: Vec<McpVar>) -> Settings {
        let mut s = Settings::default();
        s.mcp_servers.insert(
            server.into(),
            McpServer {
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "x".into(),
                    args: vec![],
                    env: vars,
                },
            },
        );
        s
    }

    fn vars(s: &Settings, server: &str) -> Vec<McpVar> {
        match &s.mcp_servers[server].transport {
            McpTransport::Stdio { env, .. } => env.clone(),
            McpTransport::Http { headers, .. } => headers.clone(),
        }
    }

    #[test]
    fn names_match_t3() {
        assert_eq!(
            mcp_name("env", "docs", false, "TOKEN"),
            "mcp-env-ZG9jcw-env-VE9LRU4"
        );
        assert_eq!(owner(Some("p1")), "project-cDE");
    }

    #[test]
    fn typed_secrets_move_to_the_store_and_renames_copy_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path());
        let before = Settings::default();
        let mut next = with(
            "docs",
            vec![var("TOKEN", "s3cret", true), var("MODE", "fast", false)],
        );
        let p = plan(&before, &mut next);
        p.apply(&store).unwrap();
        p.finish(&store);
        let saved = vars(&next, "docs");
        assert_eq!(
            (saved[0].value.as_str(), saved[0].value_redacted),
            ("", true)
        );
        assert_eq!(saved[1].value, "fast");
        let name = mcp_name("env", "docs", false, "TOKEN");
        assert_eq!(store.get(&name).unwrap().as_deref(), Some("s3cret"));
        // The session gets the value back.
        let t = materialize(&next.mcp_servers["docs"].transport, "env", "docs", &|n| {
            store.get(n).ok().flatten()
        });
        let McpTransport::Stdio { env, .. } = t else {
            panic!()
        };
        assert_eq!(env[0].value, "s3cret");

        // Renamed server and variable: copied under the new name, the old one removed.
        let before = next.clone();
        let mut renamed = vars(&before, "docs");
        renamed[0].name = "API_KEY".into();
        renamed[0].stored_as = Some(("docs".into(), "TOKEN".into()));
        let mut next = with("docs2", renamed);
        let p = plan(&before, &mut next);
        let undo = p.apply(&store).unwrap();
        assert_eq!(undo.len(), 1);
        p.finish(&store);
        assert_eq!(store.get(&name).unwrap(), None);
        assert_eq!(
            store
                .get(&mcp_name("env", "docs2", false, "API_KEY"))
                .unwrap()
                .as_deref(),
            Some("s3cret")
        );

        // Turned non-sensitive or deleted: the secret goes.
        let before = next.clone();
        let mut next = Settings::default();
        let p = plan(&before, &mut next);
        p.finish(&store);
        assert!(
            std::fs::read_dir(dir.path().join("secrets"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn undo_restores_what_a_failed_save_overwrote() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path());
        let name = mcp_name("env", "docs", false, "TOKEN");
        store.set(&name, "old").unwrap();
        let mut before = with("docs", vec![var("TOKEN", "", true)]);
        if let McpTransport::Stdio { env, .. } =
            &mut before.mcp_servers.get_mut("docs").unwrap().transport
        {
            env[0].value_redacted = true;
        }
        let mut next = with("docs", vec![var("TOKEN", "new", true)]);
        let p = plan(&before, &mut next);
        let undo = p.apply(&store).unwrap();
        assert_eq!(store.get(&name).unwrap().as_deref(), Some("new"));
        Plan::undo(&store, undo);
        assert_eq!(store.get(&name).unwrap().as_deref(), Some("old"));
    }

    #[test]
    fn a_missing_secret_is_forgotten_and_left_out_of_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path());
        let mut s = with("docs", vec![var("TOKEN", "", true)]);
        if let McpTransport::Stdio { env, .. } =
            &mut s.mcp_servers.get_mut("docs").unwrap().transport
        {
            env[0].value_redacted = true;
        }
        let t = materialize(&s.mcp_servers["docs"].transport, "env", "docs", &|_| None);
        let McpTransport::Stdio { env, .. } = t else {
            panic!()
        };
        assert!(env.is_empty());
        assert!(forget_missing(&mut s, &store));
        assert!(!vars(&s, "docs")[0].value_redacted);
    }

    #[test]
    fn names_with_separators_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path());
        assert!(store.set("a/b", "x").is_err());
        assert!(store.set("..", "x").is_err());
    }
}
