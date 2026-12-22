//! T3's `request_secret` (`OrchestratorMcpService.requestSecret`, `secrets/SecretRequests.ts`):
//! an agent asks the user for a value in a private card. The value goes to the secret store and
//! comes back as a one-use `secret_ref`, or as an owner-only file for the agent's commands; it
//! never enters the thread.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hmac::Mac as _;
use ochre_core::{
    Command, CommandError, Item, ItemId, ItemKind, ProjectId, SecretField, SecretStatus, ThreadId,
};
use serde_json::{Value, json};

use crate::{Ochre, OchreError, Update};

const DEFAULT_TIMEOUT_MS: u64 = 10 * 60_000;
const MAX_TIMEOUT_MS: u64 = 60 * 60_000;
const TTL_MS: i64 = 24 * 60 * 60_000;
const MAX_PASTED: usize = 4096;
const SALT: &str = "secret-request-salt";

pub const DECLINED: &str = "The user declined. Don't ask for it in chat or another way; say what's blocked and go on without it.";
pub const CANCELLED: &str = "The card closed with the run. Ask again with a new client_request_id only if the secret is still needed.";
pub const TIMED_OUT: &str = "No answer in time. Don't ask in chat; ask again with a new client_request_id only if it is still needed.";

#[derive(Clone, Debug, Default)]
pub struct SecretAsk {
    pub label: String,
    pub reason: String,
    pub url: Option<String>,
    pub placeholder: Option<String>,
    /// Saved as a file for a command instead of a `secret_ref`.
    pub file: bool,
    pub fields: Vec<SecretField>,
    /// Pasted in the thread already: saved as a file at once, no card.
    pub value: Option<String>,
    pub timeout_ms: Option<u64>,
    pub client_request_id: Option<String>,
}

pub use ochre_wire::threads::SecretAnswer;

fn invalid(m: &str) -> OchreError {
    CommandError::Invalid(m.into()).into()
}

fn now_ms() -> i64 {
    crate::provider::now_ms()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Ochre {
    fn files_dir(&self) -> PathBuf {
        self.secrets().dir().join("files")
    }

    /// T3's `refFor`: HMAC-SHA256 under the store's salt of the thread, the card and the field.
    fn ref_for(
        &self,
        thread: &ThreadId,
        item: &str,
        field: Option<&str>,
    ) -> Result<String, OchreError> {
        let store = self.secrets();
        let salt = match store.get(SALT)? {
            Some(s) if !s.is_empty() => s,
            _ => {
                let mut bytes = [0u8; 32];
                getrandom::fill(&mut bytes).map_err(|e| invalid(&e.to_string()))?;
                let s = hex(&bytes);
                store.set(SALT, &s)?;
                s
            }
        };
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(salt.as_bytes())
            .map_err(|e| invalid(&e.to_string()))?;
        let mut text = format!("{thread}\0{item}");
        if let Some(f) = field {
            text.push('\0');
            text.push_str(f);
        }
        mac.update(text.as_bytes());
        Ok(hex(&mac.finalize().into_bytes())[..32].to_owned())
    }

    /// Opens the card in the thread's running turn and waits for the user (T3's
    /// `request_secret`). The answer is `{status, secret_ref | file | files | note}`.
    pub async fn request_secret(
        &self,
        thread_id: &ThreadId,
        ask: SecretAsk,
    ) -> Result<Value, OchreError> {
        if !ask.fields.is_empty() {
            if ask.value.is_some() {
                return Err(invalid(
                    "`fields` values are saved as files. Leave out `value` and `delivery: \"secret_ref\"`.",
                ));
            }
            if ask.fields.len() > 8 || ask.fields.iter().any(|f| !valid_field_name(&f.name)) {
                return Err(invalid(
                    "`fields`: 1 to 8, each named with letters, digits and _.",
                ));
            }
            let mut names: Vec<_> = ask.fields.iter().map(|f| &f.name).collect();
            names.sort();
            names.dedup();
            if names.len() != ask.fields.len() {
                return Err(invalid("Field names must be unique."));
            }
        }
        if let Some(url) = &ask.url
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(invalid("`url` must be an http(s) URL."));
        }
        let turn = self
            .read(|s| s.open_turn(thread_id).map(|t| t.id.clone()))
            .ok_or_else(|| {
                invalid("Asking for a secret requires an active run owned by this MCP provider session.")
            })?;
        let key = ask
            .client_request_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // Already in the thread: saved as a file, no card.
        if let Some(value) = ask.value {
            let r = self.ref_for(thread_id, &format!("pasted\0{turn}\0{key}"), None)?;
            let file = self.files_dir().join(&r);
            if !file.exists() {
                write_secret_file(&file, &value)?;
            }
            return Ok(json!({ "status": "saved", "file": file }));
        }
        let item_id = ItemId::from(format!("secret-request:{thread_id}:{turn}:{key}").as_str());
        let mut updates = self.subscribe();
        self.dispatch(Command::OpenSecretRequest {
            item: Item {
                id: item_id.clone(),
                thread_id: thread_id.clone(),
                turn_id: turn,
                kind: ItemKind::SecretRequest {
                    label: ask.label.clone(),
                    reason: ask.reason.clone(),
                    url: ask.url.clone(),
                    placeholder: ask.placeholder.clone(),
                    file: ask.file || !ask.fields.is_empty(),
                    fields: ask.fields.clone(),
                    status: SecretStatus::Pending,
                },
                created_at: now_ms(),
            },
        })
        .await?;
        let status_of = |ochre: &Ochre| {
            ochre.read(|s| match s.items.get(&item_id).map(|i| &i.kind) {
                Some(ItemKind::SecretRequest { status, .. }) => *status,
                _ => SecretStatus::Cancelled,
            })
        };
        let wait = ask
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1_000, MAX_TIMEOUT_MS);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait);
        let mut timed_out = false;
        while status_of(self) == SecretStatus::Pending {
            tokio::select! {
                update = updates.recv() => {
                    if matches!(update, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                    let _: Option<Update> = update.ok();
                }
                () = tokio::time::sleep_until(deadline) => {
                    let _ = self
                        .dispatch(Command::CloseSecretRequest {
                            item_id: item_id.clone(),
                            status: SecretStatus::Cancelled,
                        })
                        .await;
                    timed_out = true;
                    break;
                }
            }
        }
        // Answered while it timed out: the answer wins.
        match status_of(self) {
            SecretStatus::Saved => {
                if ask.file || !ask.fields.is_empty() {
                    self.save_to_files(thread_id, &item_id, &ask.fields)
                } else {
                    let r = self.ref_for(thread_id, item_id.as_str(), None)?;
                    if self
                        .secrets()
                        .get(&format!("secret-request-{r}"))?
                        .is_none()
                    {
                        return Err(invalid(
                            "The user saved the secret, but it could not be read. Ask again with a new client_request_id.",
                        ));
                    }
                    Ok(json!({ "status": "saved", "secret_ref": format!("secret-ref:{r}") }))
                }
            }
            SecretStatus::Declined => Ok(json!({ "status": "declined", "note": DECLINED })),
            _ if timed_out => Ok(json!({ "status": "timed_out", "note": TIMED_OUT })),
            _ => Ok(json!({ "status": "cancelled", "note": CANCELLED })),
        }
    }

    fn save_to_files(
        &self,
        thread_id: &ThreadId,
        item_id: &ItemId,
        fields: &[SecretField],
    ) -> Result<Value, OchreError> {
        let store = self.secrets();
        let mut files = serde_json::Map::new();
        let names: Vec<Option<&str>> = if fields.is_empty() {
            vec![None]
        } else {
            fields.iter().map(|f| Some(f.name.as_str())).collect()
        };
        for field in &names {
            let r = self.ref_for(thread_id, item_id.as_str(), *field)?;
            let file = self.files_dir().join(&r);
            let stored = format!("secret-request-{r}");
            if let Some(entry) = store.get(&stored)? {
                let value: Value = serde_json::from_str(&entry).unwrap_or_default();
                write_secret_file(&file, value["value"].as_str().unwrap_or_default())?;
                store.remove(&stored)?;
            } else if !file.exists() {
                return Err(invalid(
                    "The user did not save this secret for shell use. Ask again with request_secret and delivery: \"file\".",
                ));
            }
            files.insert(field.unwrap_or("").to_owned(), json!(file));
        }
        Ok(if fields.is_empty() {
            json!({ "status": "saved", "file": files.remove("").unwrap_or_default() })
        } else {
            json!({ "status": "saved", "files": files })
        })
    }

    /// The user's answer to a card (T3's `secrets.answerRequest`).
    pub async fn answer_secret_request(
        &self,
        item_id: &ItemId,
        answer: SecretAnswer,
    ) -> Result<(), OchreError> {
        let (thread_id, project, fields, status, open) = self
            .read(|s| {
                let item = s.items.get(item_id)?;
                let ItemKind::SecretRequest { fields, status, .. } = &item.kind else {
                    return None;
                };
                let t = s.threads.get(&item.thread_id)?;
                let open = s
                    .turns
                    .get(&item.turn_id)
                    .is_some_and(|t| t.status.is_open());
                Some((
                    item.thread_id.clone(),
                    t.project_id.clone(),
                    fields.clone(),
                    *status,
                    open,
                ))
            })
            .ok_or_else(|| invalid("This secret request no longer exists."))?;
        if status != SecretStatus::Pending {
            return Err(invalid("This secret request was already answered."));
        }
        if !open {
            return Err(invalid(
                "The agent that asked has stopped, so this secret can't be used.",
            ));
        }
        let values: Vec<(Option<String>, String)> = match answer {
            SecretAnswer::Decline => {
                return self
                    .dispatch(Command::CloseSecretRequest {
                        item_id: item_id.clone(),
                        status: SecretStatus::Declined,
                    })
                    .await;
            }
            SecretAnswer::Save(v) if fields.is_empty() && !v.trim().is_empty() => {
                vec![(None, v.trim().to_owned())]
            }
            SecretAnswer::SaveFields(map)
                if !fields.is_empty()
                    && map.len() == fields.len()
                    && fields
                        .iter()
                        .all(|f| map.get(&f.name).is_some_and(|v| !v.trim().is_empty())) =>
            {
                fields
                    .iter()
                    .map(|f| (Some(f.name.clone()), map[&f.name].trim().to_owned()))
                    .collect()
            }
            _ => {
                return Err(invalid(
                    "This request asks for different values. Update the app and try again.",
                ));
            }
        };
        let store = self.secrets();
        let mut written: Vec<String> = vec![];
        for (field, value) in values {
            let r = self.ref_for(&thread_id, item_id.as_str(), field.as_deref())?;
            let name = format!("secret-request-{r}");
            let entry = json!({ "project_id": project, "value": value, "saved_at": now_ms() });
            if let Err(e) = store.set(&name, &entry.to_string()) {
                for n in &written {
                    let _ = store.remove(n);
                }
                tracing::warn!(error = %e, "could not store a requested secret");
                return Err(invalid("Could not store the secret."));
            }
            written.push(name);
        }
        if self
            .dispatch(Command::CloseSecretRequest {
                item_id: item_id.clone(),
                status: SecretStatus::Saved,
            })
            .await
            .is_err()
        {
            for n in &written {
                let _ = store.remove(n);
            }
            return Err(invalid(
                "Saved the secret, but could not update the request.",
            ));
        }
        Ok(())
    }

    /// Saves a key pasted in the composer as an owner-only file (T3's `savePasted`), which the
    /// sweep removes after a day like an answered card's.
    pub fn store_pasted_secret(
        &self,
        thread_id: Option<&ThreadId>,
        value: &str,
    ) -> Result<PathBuf, OchreError> {
        let value = value.trim();
        if value.is_empty() || value.len() > MAX_PASTED {
            return Err(invalid("A secret has 1 to 4096 characters."));
        }
        let draft = ThreadId::from("draft");
        let key = format!("pasted\0composer\0{}", uuid::Uuid::new_v4());
        let r = self.ref_for(thread_id.unwrap_or(&draft), &key, None)?;
        let file = self.files_dir().join(&r);
        write_secret_file(&file, value)?;
        Ok(file)
    }

    /// Spends a `secret_ref` for `project` (T3's `SecretRequests.consume`): once, within a day.
    pub fn consume_secret_ref(
        &self,
        secret_ref: &str,
        project: &ProjectId,
    ) -> Result<String, OchreError> {
        let r = secret_ref
            .strip_prefix("secret-ref:")
            .filter(|r| {
                r.len() == 32
                    && r.chars()
                        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
            })
            .ok_or_else(|| invalid("That secretRef is not valid."))?;
        let store = self.secrets();
        let name = format!("secret-request-{r}");
        let unavailable = || {
            invalid(
                "That secretRef was already used or does not exist. Ask the user again with request_secret.",
            )
        };
        let entry: Value = store
            .get(&name)
            .map_err(|_| invalid("Could not read the secret."))?
            .and_then(|e| serde_json::from_str(&e).ok())
            .ok_or_else(unavailable)?;
        if entry["project_id"].as_str() != Some(project.as_str()) {
            return Err(unavailable());
        }
        if entry["saved_at"]
            .as_i64()
            .is_none_or(|at| now_ms() - at > TTL_MS)
        {
            return Err(invalid(
                "That secretRef expired. Ask the user again with request_secret.",
            ));
        }
        store
            .remove(&name)
            .map_err(|_| invalid("Could not use that secretRef. Try again."))?;
        Ok(entry["value"].as_str().unwrap_or_default().to_owned())
    }

    /// Removes secret files and unspent answers older than a day, now and every hour.
    pub(crate) fn start_secret_sweeps(&self) {
        let ochre = self.clone();
        tokio::spawn(async move {
            loop {
                let (dir, files) = (ochre.secrets().dir().to_owned(), ochre.files_dir());
                let _ = tokio::task::spawn_blocking(move || sweep(&dir, &files)).await;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
    }
}

/// Written whole and owner-only, then renamed into place, so a command never reads half.
fn write_secret_file(file: &Path, value: &str) -> Result<(), OchreError> {
    let dir = file.parent().unwrap_or(file);
    std::fs::create_dir_all(dir)?;
    crate::secrets::owner_only(dir, 0o700);
    let partial = file.with_extension("partial");
    let _ = std::fs::remove_file(&partial);
    std::fs::write(&partial, value)?;
    crate::secrets::owner_only(&partial, 0o600);
    std::fs::rename(&partial, file)?;
    Ok(())
}

fn sweep(store_dir: &Path, files: &Path) {
    let old = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_millis() as i64 > TTL_MS)
    };
    for entry in std::fs::read_dir(files).into_iter().flatten().flatten() {
        let p = entry.path();
        if old(&p) {
            let _ = std::fs::remove_file(p);
        }
    }
    for entry in std::fs::read_dir(store_dir).into_iter().flatten().flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("secret-request-")
            && name.ends_with(".bin")
            && name != format!("{SALT}.bin")
        {
            let stale = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["saved_at"].as_i64())
                .is_none_or(|at| now_ms() - at > TTL_MS);
            if stale {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}
