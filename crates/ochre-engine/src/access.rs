//! Who may reach this Ochre from outside: pairing links and the sessions they become (T3's
//! `PairingGrantStore` and `SessionStore`, docs/internals/04_environment-auth.md).
//!
//! Kept in `<home>/auth.json` as hashes only: a link's secret and a session's token are shown
//! once and never stored. The local window, the CLI and MCP keep using `endpoint.json`'s token,
//! which is the owner and is not a session.

use ochre_core::Millis;
use ochre_wire::{AccessList, CreatedGrant, GrantInfo, PairedSession, Scope, Scopes, SessionInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::broadcast;

/// How long a pairing link works (T3's pairing credential TTL).
pub const GRANT_TTL_MS: Millis = 10 * 60 * 1000;
/// A session unused this long must pair again (T3's 30 days).
pub const SESSION_IDLE_MS: Millis = 30 * 24 * 60 * 60 * 1000;
/// `last_seen` reaches the disk at most this often per session.
const SEEN_WRITE_EVERY_MS: Millis = 60 * 1000;
/// Spent and revoked records are dropped from the file after this long.
const KEEP_RECORDS_MS: Millis = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    /// The caller may not do this (a scope it lacks, or one it cannot hand out).
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Invalid(String),
    #[error("not found")]
    NotFound,
    /// `auth.json` could not be written, with what that means for what was asked.
    #[error("{0}")]
    NotSaved(String),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct GrantRecord {
    id: String,
    secret_hash: String,
    label: Option<String>,
    scopes: Vec<Scope>,
    created_at: Millis,
    expires_at: Millis,
    /// The session this link became, once used.
    #[serde(default)]
    consumed_by: Option<String>,
    #[serde(default)]
    revoked_at: Option<Millis>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct SessionRecord {
    id: String,
    token_hash: String,
    /// The browser's pair: its cookie, and the key its page sends beside it.
    #[serde(default)]
    cookie_hash: Option<String>,
    #[serde(default)]
    page_key_hash: Option<String>,
    label: Option<String>,
    scopes: Vec<Scope>,
    created_at: Millis,
    last_seen: Millis,
    #[serde(default)]
    revoked_at: Option<Millis>,
    /// `last_seen` as last written to disk.
    #[serde(skip)]
    persisted_seen: Millis,
}

#[derive(Serialize, Deserialize, Default, Debug)]
struct Data {
    #[serde(default)]
    grants: Vec<GrantRecord>,
    #[serde(default)]
    sessions: Vec<SessionRecord>,
    #[serde(default)]
    allow_insecure_pairing: bool,
    /// The file is behind what is here: the last write failed.
    #[serde(skip)]
    unsaved: bool,
}

pub struct Access {
    path: PathBuf,
    data: Mutex<Data>,
    revoked: broadcast::Sender<String>,
}

/// Where a pairing link points: the secret rides in the fragment, which browsers never send to a
/// server and proxies and access logs never see.
pub use ochre_wire::pairing_url;

/// Whether a request that reached the owner's own loopback port also came from this machine: not
/// through a tunnel, `tailscale serve` or another proxy pointed at that port. Which listener
/// accepted it is what makes it the owner's; this can only take that away, so nothing a client
/// or a proxy writes in a header gains anything. A raw TCP forward leaves no trace to see here.
pub fn came_directly<'a>(
    host: Option<&str>,
    mut header_names: impl Iterator<Item = &'a str>,
) -> bool {
    let local = host.is_some_and(|host| {
        let name = match host.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => host,
        };
        name.eq_ignore_ascii_case("localhost")
            // How a container on this machine names it.
            || name.eq_ignore_ascii_case("host.docker.internal")
            || name
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    local
        && !header_names.any(|name| {
            matches!(name, "forwarded" | "via" | "x-real-ip" | "true-client-ip")
                || ["x-forwarded-", "cf-", "tailscale-"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
        })
}

fn hash(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn random(prefix: &str, bytes: usize) -> String {
    use base64::Engine as _;
    let mut buf = vec![0u8; bytes];
    // An OS random source that fails is not one to guess credentials from.
    getrandom::fill(&mut buf).expect("the operating system's random source");
    format!(
        "{prefix}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
    )
}

fn scopes_of(list: &[Scope]) -> Scopes {
    Scopes::only(list.iter().copied())
}

fn session_info(s: &SessionRecord) -> SessionInfo {
    SessionInfo {
        id: s.id.clone(),
        label: s.label.clone(),
        scopes: s.scopes.clone(),
        created_at: s.created_at,
        last_seen: s.last_seen,
        revoked_at: s.revoked_at,
    }
}

fn clean_label(label: Option<String>) -> Option<String> {
    label
        .map(|l| l.trim().chars().take(80).collect::<String>())
        .filter(|l| !l.is_empty())
}

impl Access {
    pub fn path(home: &Path) -> PathBuf {
        home.join("auth.json")
    }

    /// Reads `<home>/auth.json`. A file that cannot be read is moved aside and access starts empty:
    /// nobody is let in on the strength of a file Ochre cannot understand.
    pub fn open(home: &Path, now: Millis) -> Self {
        let path = Self::path(home);
        let mut data = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Data>(&bytes).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "auth.json is unreadable; starting without sessions");
                let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                Data::default()
            }),
            Err(_) => Data::default(),
        };
        data.grants
            .retain(|g| now - g.expires_at.max(g.revoked_at.unwrap_or(0)) < KEEP_RECORDS_MS);
        data.sessions.retain(|s| {
            s.revoked_at.is_none_or(|at| now - at < KEEP_RECORDS_MS)
                && now - s.last_seen < SESSION_IDLE_MS + KEEP_RECORDS_MS
        });
        for s in &mut data.sessions {
            s.persisted_seen = s.last_seen;
        }
        Self {
            path,
            data: Mutex::new(data),
            revoked: broadcast::channel(64).0,
        }
    }

    /// Writes the file. Until a write works, what is here holds for this run alone.
    fn save(&self, data: &mut Data) -> std::io::Result<()> {
        let result = serde_json::to_vec_pretty(data)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = self.path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, &self.path)
            });
        data.unsaved = result.is_err();
        result.inspect_err(|e| tracing::warn!(error = %e, "could not save auth.json"))
    }

    /// Saves something taken away. It holds from now on either way; a write that fails is what
    /// the owner has to know about, because the next start reads the old file.
    fn save_removal(&self, data: &mut Data) -> Result<(), AccessError> {
        self.save(data).map_err(|e| {
            AccessError::NotSaved(format!(
                "Done for now, but it could not be saved and comes undone when Ochre restarts: {e}. Ochre tries again while its list of clients is open; free some disk space, or remove auth.json from its data folder to end every session."
            ))
        })
    }

    /// Cancels the unused links made at `since` or later.
    fn cancel_links(data: &mut Data, now: Millis, since: Millis) {
        let open = |g: &&mut GrantRecord| {
            g.created_at >= since && g.consumed_by.is_none() && g.revoked_at.is_none()
        };
        for g in data.grants.iter_mut().filter(open) {
            g.revoked_at = Some(now);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A one-time pairing link for `scopes`. `caller` must hold `admin` and every scope it hands
    /// out (T3: "`access:write` hands out what the session holds").
    pub fn create_grant(
        &self,
        now: Millis,
        caller: &Scopes,
        label: Option<String>,
        scopes: &[Scope],
    ) -> Result<CreatedGrant, AccessError> {
        if !caller.allows(Scope::Admin) {
            return Err(AccessError::Forbidden(
                "creating a pairing link needs the admin scope".into(),
            ));
        }
        let wanted = scopes_of(scopes);
        if wanted.allows(Scope::Owner) {
            return Err(AccessError::Forbidden(
                "the owner scope cannot be handed out".into(),
            ));
        }
        if wanted.is_empty() {
            return Err(AccessError::Invalid("choose at least one scope".into()));
        }
        if !caller.contains_all(&wanted) {
            return Err(AccessError::Forbidden(
                "a link cannot carry a scope its creator does not hold".into(),
            ));
        }
        let secret = random("", 24);
        let record = GrantRecord {
            id: random("g_", 9),
            secret_hash: hash(&secret),
            label: clean_label(label),
            scopes: wanted.iter().collect(),
            created_at: now,
            expires_at: now + GRANT_TTL_MS,
            consumed_by: None,
            revoked_at: None,
        };
        let created = CreatedGrant {
            id: record.id.clone(),
            secret,
            label: record.label.clone(),
            scopes: record.scopes.clone(),
            created_at: now,
            expires_at: record.expires_at,
        };
        let mut data = self.lock();
        data.grants.push(record);
        if let Err(e) = self.save(&mut data) {
            data.grants.pop();
            return Err(AccessError::NotSaved(format!(
                "The link could not be saved, so it was not made: {e}"
            )));
        }
        Ok(created)
    }

    /// Spends a pairing link for a session. The session's scopes are the link's, narrowed by
    /// `requested` and never widened; a request that leaves none fails before the link is used.
    pub fn exchange(
        &self,
        now: Millis,
        secret: &str,
        label: Option<String>,
        requested: Option<&[Scope]>,
    ) -> Result<PairedSession, AccessError> {
        let invalid = || AccessError::Invalid("this pairing link is invalid or has expired".into());
        let wanted = hash(secret);
        let mut data = self.lock();
        let grant = data
            .grants
            .iter_mut()
            .find(|g| g.secret_hash == wanted)
            .filter(|g| g.consumed_by.is_none() && g.revoked_at.is_none() && now < g.expires_at)
            .ok_or_else(invalid)?;
        let granted = scopes_of(&grant.scopes);
        let scopes = match requested {
            Some(list) => granted.intersect(&scopes_of(list)),
            None => granted,
        };
        if scopes.is_empty() {
            return Err(AccessError::Invalid(
                "none of the requested scopes are in this pairing link".into(),
            ));
        }
        let token = random("ochs_", 32);
        let (cookie, page_key) = (random("ochc_", 32), random("ochp_", 24));
        let session = SessionRecord {
            id: random("s_", 9),
            token_hash: hash(&token),
            cookie_hash: Some(hash(&cookie)),
            page_key_hash: Some(hash(&page_key)),
            label: clean_label(label).or_else(|| grant.label.clone()),
            scopes: scopes.iter().collect(),
            created_at: now,
            last_seen: now,
            revoked_at: None,
            persisted_seen: now,
        };
        let grant_id = grant.id.clone();
        grant.consumed_by = Some(session.id.clone());
        let paired = PairedSession {
            session: session_info(&session),
            token,
            page_key,
            cookie,
        };
        data.sessions.push(session);
        // A link whose use is not on record would work again after a restart.
        if let Err(e) = self.save(&mut data) {
            data.sessions.pop();
            for g in data.grants.iter_mut().filter(|g| g.id == grant_id) {
                g.consumed_by = None;
            }
            return Err(AccessError::NotSaved(format!(
                "Ochre could not save the new session, so this device was not paired: {e}"
            )));
        }
        Ok(paired)
    }

    /// The live session a token belongs to, marked as seen. A revoked session, or one unused for
    /// 30 days, is none.
    pub fn authenticate(&self, now: Millis, token: &str) -> Option<SessionInfo> {
        let wanted = hash(token);
        self.found(now, |s| s.token_hash == wanted)
    }

    /// The same for a browser, by its cookie and the key its page holds. A browser sends a cookie
    /// to every port of the host it came from, so another server there sees it; the key stays
    /// with this origin's pages, and neither is any use alone.
    pub fn authenticate_page(
        &self,
        now: Millis,
        cookie: &str,
        page_key: &str,
    ) -> Option<SessionInfo> {
        let (cookie, key) = (hash(cookie), hash(page_key));
        self.found(now, |s| {
            s.cookie_hash.as_deref() == Some(&cookie) && s.page_key_hash.as_deref() == Some(&key)
        })
    }

    fn found(&self, now: Millis, is: impl Fn(&SessionRecord) -> bool) -> Option<SessionInfo> {
        let mut data = self.lock();
        let session = data.sessions.iter_mut().find(|s| is(s))?;
        if session.revoked_at.is_some() || now - session.last_seen >= SESSION_IDLE_MS {
            return None;
        }
        session.last_seen = now;
        let info = session_info(session);
        if now - session.persisted_seen >= SEEN_WRITE_EVERY_MS {
            session.persisted_seen = now;
            let _ = self.save(&mut data);
        }
        Some(info)
    }

    /// Whether the session can still be used, for a socket that outlives its upgrade.
    pub fn is_live(&self, now: Millis, session_id: &str) -> bool {
        self.lock().sessions.iter().any(|s| {
            s.id == session_id && s.revoked_at.is_none() && now - s.last_seen < SESSION_IDLE_MS
        })
    }

    pub fn session_scopes(&self, session_id: &str) -> Option<Scopes> {
        self.lock()
            .sessions
            .iter()
            .find(|s| s.id == session_id && s.revoked_at.is_none())
            .map(|s| scopes_of(&s.scopes))
    }

    pub fn list(&self, now: Millis) -> AccessList {
        let mut data = self.lock();
        // The Sharing page asks once a second, so a full disk that has room again is noticed.
        if data.unsaved {
            let _ = self.save(&mut data);
        }
        let mut sessions: Vec<_> = data
            .sessions
            .iter()
            .filter(|s| s.revoked_at.is_none() && now - s.last_seen < SESSION_IDLE_MS)
            .map(session_info)
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        let mut grants: Vec<_> = data
            .grants
            .iter()
            .filter(|g| g.consumed_by.is_none() && g.revoked_at.is_none() && now < g.expires_at)
            .map(|g| GrantInfo {
                id: g.id.clone(),
                label: g.label.clone(),
                scopes: g.scopes.clone(),
                created_at: g.created_at,
                expires_at: g.expires_at,
            })
            .collect();
        grants.sort_by_key(|g| std::cmp::Reverse(g.created_at));
        AccessList {
            sessions,
            grants,
            allow_insecure_pairing: data.allow_insecure_pairing,
        }
    }

    /// Ends a session: its token stops working and sockets it holds are told to close. One that
    /// could make pairing links takes every unused link made since it paired with it: an admin
    /// makes them itself, and a session that runs commands can have the owner's CLI make them, so
    /// who made a link says nothing.
    pub fn revoke_session(&self, now: Millis, id: &str) -> Result<(), AccessError> {
        let mut data = self.lock();
        let session = data
            .sessions
            .iter_mut()
            .find(|s| s.id == id && s.revoked_at.is_none())
            .ok_or(AccessError::NotFound)?;
        session.revoked_at = Some(now);
        let makes_links = [Scope::Admin, Scope::Operate]
            .iter()
            .any(|s| session.scopes.contains(s));
        if makes_links {
            let since = session.created_at;
            Self::cancel_links(&mut data, now, since);
        }
        let saved = self.save_removal(&mut data);
        let _ = self.revoked.send(id.to_owned());
        saved
    }

    /// T3's "Revoke others": every session but `keep`, and every unused link. Returns how many
    /// sessions ended.
    pub fn revoke_other_sessions(
        &self,
        now: Millis,
        keep: Option<&str>,
    ) -> Result<usize, AccessError> {
        let mut data = self.lock();
        let mut ended = Vec::new();
        for s in data
            .sessions
            .iter_mut()
            .filter(|s| s.revoked_at.is_none() && Some(s.id.as_str()) != keep)
        {
            s.revoked_at = Some(now);
            ended.push(s.id.clone());
        }
        Self::cancel_links(&mut data, now, Millis::MIN);
        let saved = self.save_removal(&mut data);
        for id in &ended {
            let _ = self.revoked.send(id.clone());
        }
        saved.map(|()| ended.len())
    }

    pub fn revoke_grant(&self, now: Millis, id: &str) -> Result<(), AccessError> {
        let mut data = self.lock();
        let grant = data
            .grants
            .iter_mut()
            .find(|g| g.id == id && g.consumed_by.is_none() && g.revoked_at.is_none())
            .ok_or(AccessError::NotFound)?;
        grant.revoked_at = Some(now);
        self.save_removal(&mut data)
    }

    /// Session ids as they are revoked.
    pub fn revocations(&self) -> broadcast::Receiver<String> {
        self.revoked.subscribe()
    }

    pub fn allow_insecure_pairing(&self) -> bool {
        self.lock().allow_insecure_pairing
    }

    pub(crate) fn set_allow_insecure_pairing(&self, allow: bool) -> Result<(), AccessError> {
        let mut data = self.lock();
        data.allow_insecure_pairing = allow;
        self.save_removal(&mut data)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn access() -> (tempfile::TempDir, Access) {
        let dir = tempfile::tempdir().unwrap();
        let access = Access::open(dir.path(), 0);
        (dir, access)
    }

    fn link(a: &Access, now: Millis, scopes: &[Scope]) -> CreatedGrant {
        a.create_grant(now, &Scopes::owner(), Some("phone".into()), scopes)
            .unwrap()
    }

    #[test]
    fn a_proxied_request_is_told_from_a_direct_one() {
        let ask = |host: &str, names: &[&str]| came_directly(Some(host), names.iter().copied());
        for host in [
            "127.0.0.1:9",
            "localhost:9",
            "LOCALHOST",
            "[::1]:9",
            "127.0.0.2",
        ] {
            assert!(ask(host, &["host", "authorization"]), "{host}");
        }
        for host in [
            "desk.tail1.ts.net",
            "x.trycloudflare.com",
            "192.168.1.5:9",
            "",
        ] {
            assert!(!ask(host, &["host"]), "{host}");
        }
        for name in [
            "x-forwarded-for",
            "cf-ray",
            "tailscale-user-login",
            "via",
            "forwarded",
        ] {
            assert!(!ask("127.0.0.1:9", &["host", name]), "{name}");
        }
        assert!(!came_directly(None, std::iter::empty()));
    }

    #[test]
    fn a_link_pairs_once_and_the_file_keeps_only_hashes() {
        let (dir, a) = access();
        let grant = link(&a, 0, &[Scope::Read, Scope::Operate]);
        let paired = a.exchange(1, &grant.secret, None, None).unwrap();
        assert_eq!(paired.session.label.as_deref(), Some("phone"));
        assert_eq!(paired.session.scopes, [Scope::Read, Scope::Operate]);
        assert!(a.exchange(2, &grant.secret, None, None).is_err(), "spent");
        let file = std::fs::read_to_string(Access::path(dir.path())).unwrap();
        assert!(!file.contains(&grant.secret) && !file.contains(&paired.token));
        assert!(file.contains(&hash(&paired.token)));
    }

    #[test]
    fn a_link_expires_after_ten_minutes() {
        let (_d, a) = access();
        let grant = link(&a, 0, &[Scope::Read]);
        assert!(a.list(GRANT_TTL_MS - 1).grants.len() == 1);
        assert!(a.list(GRANT_TTL_MS).grants.is_empty());
        assert!(a.exchange(GRANT_TTL_MS, &grant.secret, None, None).is_err());
        let fresh = link(&a, 0, &[Scope::Read]);
        assert!(
            a.exchange(GRANT_TTL_MS - 1, &fresh.secret, None, None)
                .is_ok()
        );
    }

    #[test]
    fn pairing_narrows_scopes_and_never_widens_them() {
        let (_d, a) = access();
        let g = link(&a, 0, &[Scope::Read, Scope::Operate]);
        let s = a
            .exchange(1, &g.secret, None, Some(&[Scope::Read, Scope::Admin]))
            .unwrap();
        assert_eq!(s.session.scopes, [Scope::Read], "admin was never granted");
        // A request with nothing in common fails and leaves the link usable.
        let g = link(&a, 0, &[Scope::Read]);
        assert!(
            a.exchange(1, &g.secret, None, Some(&[Scope::Admin]))
                .is_err()
        );
        assert!(a.exchange(2, &g.secret, None, None).is_ok());
    }

    #[test]
    fn creating_a_link_needs_admin_and_cannot_hand_out_more_than_the_creator_holds() {
        let (_d, a) = access();
        let reader = Scopes::only([Scope::Read]);
        assert!(matches!(
            a.create_grant(0, &reader, None, &[Scope::Read]),
            Err(AccessError::Forbidden(_))
        ));
        let admin = Scopes::only([Scope::Admin, Scope::Read]);
        assert!(matches!(
            a.create_grant(0, &admin, None, &[Scope::Read, Scope::Operate]),
            Err(AccessError::Forbidden(_))
        ));
        assert!(matches!(
            a.create_grant(0, &admin, None, &[]),
            Err(AccessError::Invalid(_))
        ));
        assert!(a.create_grant(0, &admin, None, &[Scope::Read]).is_ok());
    }

    #[test]
    fn a_session_token_works_until_revoked() {
        let (_d, a) = access();
        let g = link(&a, 0, &[Scope::Read]);
        let paired = a.exchange(1, &g.secret, None, None).unwrap();
        assert!(a.authenticate(5, &paired.token).is_some());
        assert!(a.authenticate(5, "ochs_wrong").is_none());
        assert_eq!(a.authenticate(9, &paired.token).unwrap().last_seen, 9);
        let mut rx = a.revocations();
        a.revoke_session(10, &paired.session.id).unwrap();
        assert!(a.authenticate(11, &paired.token).is_none());
        assert!(!a.is_live(11, &paired.session.id));
        assert_eq!(rx.try_recv().unwrap(), paired.session.id);
        assert_eq!(
            a.revoke_session(12, &paired.session.id),
            Err(AccessError::NotFound)
        );
        assert!(a.list(12).sessions.is_empty());
    }

    #[test]
    fn a_browser_needs_its_cookie_and_its_pages_key() {
        let (_d, a) = access();
        let pair = || {
            let g = link(&a, 0, &[Scope::Read]);
            a.exchange(1, &g.secret, None, None).unwrap()
        };
        let (one, two) = (pair(), pair());
        assert!(a.authenticate_page(2, &one.cookie, &one.page_key).is_some());
        for (cookie, key) in [
            (&one.cookie, &two.page_key),
            (&one.cookie, &String::new()),
            (&one.token, &one.page_key),
            (&one.page_key, &one.cookie),
        ] {
            assert!(a.authenticate_page(2, cookie, key).is_none());
        }
        assert!(
            a.authenticate(2, &one.cookie).is_none(),
            "no bearer token either"
        );
        a.revoke_session(3, &one.session.id).unwrap();
        assert!(a.authenticate_page(4, &one.cookie, &one.page_key).is_none());
    }

    #[test]
    fn a_session_unused_for_thirty_days_must_pair_again() {
        let (_d, a) = access();
        let g = link(&a, 0, &[Scope::Read]);
        let paired = a.exchange(0, &g.secret, None, None).unwrap();
        let day = 24 * 60 * 60 * 1000;
        assert!(a.authenticate(29 * day, &paired.token).is_some());
        // Seen on day 29, so it lives to day 59.
        assert!(a.authenticate(58 * day, &paired.token).is_some());
        assert!(
            a.authenticate(58 * day + SESSION_IDLE_MS, &paired.token)
                .is_none()
        );
    }

    #[test]
    fn a_revoked_link_cannot_pair_and_revoke_others_keeps_one() {
        let (_d, a) = access();
        let g = link(&a, 0, &[Scope::Read]);
        a.revoke_grant(1, &g.id).unwrap();
        assert!(a.exchange(2, &g.secret, None, None).is_err());
        let one = a
            .exchange(2, &link(&a, 0, &[Scope::Read]).secret, None, None)
            .unwrap();
        let two = a
            .exchange(2, &link(&a, 0, &[Scope::Read]).secret, None, None)
            .unwrap();
        assert_eq!(a.revoke_other_sessions(3, Some(&one.session.id)), Ok(1));
        assert!(a.authenticate(4, &one.token).is_some());
        assert!(a.authenticate(4, &two.token).is_none());
    }

    #[test]
    fn sessions_survive_a_restart_and_a_broken_file_lets_nobody_in() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path(), 0);
        let g = a
            .create_grant(0, &Scopes::owner(), None, &[Scope::Read])
            .unwrap();
        let paired = a.exchange(1, &g.secret, None, None).unwrap();
        drop(a);
        let a = Access::open(dir.path(), 2);
        assert!(a.authenticate(3, &paired.token).is_some());
        drop(a);
        std::fs::write(Access::path(dir.path()), b"{ not json").unwrap();
        let a = Access::open(dir.path(), 4);
        assert!(a.authenticate(5, &paired.token).is_none());
        assert!(Access::path(dir.path()).with_extension("json.bad").exists());
    }

    #[test]
    fn a_revoked_session_takes_the_links_it_could_have_made() {
        let (_d, a) = access();
        let pair = |scope: Scope, now: Millis| {
            let g = link(&a, now, &[scope]);
            a.exchange(now, &g.secret, None, None).unwrap().session.id
        };
        let works = |g: &CreatedGrant, now: Millis| a.list(now).grants.iter().any(|x| x.id == g.id);
        let before = link(&a, 1, &[Scope::Read]);
        let (reader, runner, admin) = (
            pair(Scope::Read, 2),
            pair(Scope::Operate, 2),
            pair(Scope::Admin, 5),
        );
        let after = link(&a, 3, &[Scope::Read]);
        a.revoke_session(6, &reader).unwrap();
        assert!(works(&after, 6), "a reader makes no links");
        a.revoke_session(6, &admin).unwrap();
        assert!(works(&after, 6), "made before the admin paired");
        a.revoke_session(6, &runner).unwrap();
        assert!(!works(&after, 6) && works(&before, 6));
        a.revoke_other_sessions(7, None).unwrap();
        assert!(!works(&before, 7));
    }

    #[test]
    fn what_cannot_be_saved_is_refused_or_said() {
        let (dir, a) = access();
        let g = link(&a, 0, &[Scope::Read]);
        let paired = a.exchange(1, &g.secret, None, None).unwrap();
        let open = link(&a, 1, &[Scope::Read]);
        // Stands for a full disk or a locked file.
        let blocked = dir.path().join("auth.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let not_saved = |r: Result<(), AccessError>| matches!(r, Err(AccessError::NotSaved(_)));
        assert!(not_saved(a.exchange(2, &open.secret, None, None).map(drop)));
        let made = a.create_grant(2, &Scopes::owner(), None, &[Scope::Read]);
        assert!(not_saved(made.map(drop)));
        let list = a.list(2);
        assert_eq!(list.sessions.len(), 1, "nobody was let in");
        assert_eq!(list.grants.len(), 1, "and the link is not spent");
        assert!(not_saved(a.set_allow_insecure_pairing(false)));
        let mut told = a.revocations();
        assert!(not_saved(a.revoke_session(3, &paired.session.id)));
        assert!(
            a.authenticate(3, &paired.token).is_none(),
            "ended all the same"
        );
        assert_eq!(told.try_recv().unwrap(), paired.session.id);
        assert!(not_saved(a.revoke_other_sessions(3, None).map(drop)));
        // Room again: the next look at the list saves it, and the restart keeps it.
        std::fs::remove_dir(&blocked).unwrap();
        a.list(4);
        let again = Access::open(dir.path(), 5);
        assert!(again.authenticate(5, &paired.token).is_none());
    }

    #[test]
    fn an_unknown_secret_and_an_expired_one_look_the_same() {
        let (_d, a) = access();
        let g = link(&a, 0, &[Scope::Read]);
        let wrong = a.exchange(1, "nope", None, None).unwrap_err();
        let late = a
            .exchange(GRANT_TTL_MS + 1, &g.secret, None, None)
            .unwrap_err();
        assert_eq!(wrong, late);
    }
}
