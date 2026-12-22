//! The window's side of the reverse channel: claiming a role and answering the host's jobs.
//! Answers and page events leave in one ordered queue, so an event never passes the answer that
//! was sent before it.

use crate::client::{Client, ClientError};
use ochre_wire::host_jobs::{JobResult, LinkEvent, ProxyNote, Role, RoleParams, Shown};
use ochre_wire::method;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// The roles this window claimed. A claim belongs to its socket, so each new connection claims
/// them again; a window that never claimed (a browser page) has none to claim.
pub(crate) struct Roles {
    window: String,
    /// By role, whether the host ever granted it.
    claimed: Mutex<HashMap<Role, bool>>,
    /// The tabs last reported as shown.
    shown: Mutex<Vec<String>>,
}

impl Default for Roles {
    fn default() -> Self {
        Self {
            window: uuid::Uuid::new_v4().to_string(),
            claimed: Mutex::default(),
            shown: Mutex::default(),
        }
    }
}

impl Client {
    /// Takes the role from whoever holds it; the host then sends this window its jobs
    /// (`ClientUpdate::HostJob`). The client claims it again whenever the connection comes back,
    /// until it is released.
    pub async fn host_claim(&self, role: Role) -> Result<(), ClientError> {
        self.claimed().entry(role).or_default();
        self.claim(role, false).await
    }

    async fn claim(&self, role: Role, again: bool) -> Result<(), ClientError> {
        let window = self.inner.roles.window.clone();
        self.call::<method::HostClaim>(RoleParams {
            role,
            window,
            again,
        })
        .await?;
        if let Some(granted) = self.claimed().get_mut(&role) {
            *granted = true;
        }
        Ok(())
    }

    fn claimed(&self) -> std::sync::MutexGuard<'_, HashMap<Role, bool>> {
        self.inner
            .roles
            .claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A new connection: the host forgot this window's roles and shown tabs with the old one.
    pub(crate) fn claim_again(&self) {
        let roles: Vec<(Role, bool)> = self.claimed().iter().map(|(r, g)| (*r, *g)).collect();
        if roles.is_empty() {
            return;
        }
        let client = self.clone();
        self.spawn(async move {
            for (role, granted) in roles {
                if let Err(error) = client.claim(role, granted).await {
                    tracing::warn!(?role, %error, "could not claim the role again");
                }
            }
            let shown = client
                .inner
                .roles
                .shown
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            client.host_shown(shown);
        });
    }

    pub fn host_release(&self, role: Role) {
        self.claimed().remove(&role);
        let params = RoleParams {
            role,
            window: self.inner.roles.window.clone(),
            again: false,
        };
        self.enqueue_on(true, "host_release", &params, None);
    }

    /// How job `id` ended.
    pub fn host_answer(&self, id: u64, result: Result<Value, String>) {
        let (ok, error) = match result {
            Ok(value) => (Some(value), None),
            Err(error) => (None, Some(error)),
        };
        self.enqueue_on(true, "host_result", &JobResult { id, ok, error }, None);
    }

    /// A protocol event a page raised.
    pub fn host_event(&self, link: &str, method: String, params: Value) {
        self.enqueue_on(
            true,
            "host_event",
            &LinkEvent {
                link: link.to_owned(),
                method,
                params,
            },
            None,
        );
    }

    /// The tabs this window shows now.
    pub fn host_shown(&self, tabs: Vec<String>) {
        self.inner
            .roles
            .shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone_from(&tabs);
        self.enqueue_on(true, "host_shown", &Shown { tabs }, None);
    }

    /// A host only a fake-IP DNS answered.
    pub fn host_proxy_note(&self, host: String, address: String) {
        self.enqueue_on(true, "host_proxy_note", &ProxyNote { host, address }, None);
    }
}
