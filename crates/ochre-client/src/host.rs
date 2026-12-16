//! The window's side of the reverse channel: claiming a role and answering the host's jobs.
//! Answers and page events leave in one ordered queue, so an event never passes the answer that
//! was sent before it.

use crate::client::{Client, ClientError};
use ochre_wire::host_jobs::{JobResult, LinkEvent, ProxyNote, Role, RoleParams, Shown};
use ochre_wire::method;
use serde_json::Value;

impl Client {
    /// Takes the role from whoever holds it; the host then sends this window its jobs
    /// (`ClientUpdate::HostJob`). Claim again after the connection came back.
    pub async fn host_claim(&self, role: Role) -> Result<(), ClientError> {
        self.call::<method::HostClaim>(RoleParams { role })
            .await
            .map(|_| ())
    }

    pub fn host_release(&self, role: Role) {
        self.enqueue_on(true, "host_release", &RoleParams { role }, None);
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
        self.enqueue_on(true, "host_shown", &Shown { tabs }, None);
    }

    /// A host only a fake-IP DNS answered.
    pub fn host_proxy_note(&self, host: String, address: String) {
        self.enqueue_on(true, "host_proxy_note", &ProxyNote { host, address }, None);
    }
}
