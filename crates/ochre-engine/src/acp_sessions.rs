//! An ACP agent's own sessions (T3's `AcpRegistrySessions.ts`): list them, import one as an
//! Ochre thread with its history (replayed by `session/load`), or delete it at the agent.

use serde_json::{Value, json};

use ochre_core::{
    Command, CommandError, Item, ItemId, ItemKind, PermissionMode, ProjectId, ProviderKind, Thread,
    ThreadId, Turn, TurnId, TurnStatus,
};

use crate::acp_auth::Conn;
use crate::{Ochre, OchreError};
pub use ochre_wire::acp_sessions::{NativeSession, SessionCapabilities, SessionPage};

/// What the user typed of a prompt the agent replays: without the instructions Ochre (or T3)
/// wrapped the first one in, and T3's runtime block after it (T3's `stripT3PromptInstructions`).
fn typed(text: &str) -> String {
    let envelope = |tag: &str| {
        let rest = text.strip_prefix(&format!("<{tag}>"))?;
        let (_, rest) = rest.split_once(&format!("</{tag}>"))?;
        let rest = rest.trim_start().strip_prefix("<user_request>")?;
        let (said, after) = rest.rsplit_once("</user_request>")?;
        let after = after.trim_start();
        (after.is_empty() || after.starts_with("<runtime_info>")).then(|| {
            let said = said.strip_prefix('\n').unwrap_or(said);
            said.strip_suffix('\n').unwrap_or(said).to_owned()
        })
    };
    if let Some(said) = [
        "ochre_instructions",
        "t3_code_instructions",
        "t3_code_orchestration_instructions",
    ]
    .into_iter()
    .find_map(envelope)
    {
        return said;
    }
    // A follow-up with changed runtime instructions. A quoted block has more text after it.
    let start = text.rfind("<runtime_info>In case you're asked: you are running in ");
    match start.and_then(|at| Some((at, text[at..].split_once("</runtime_info>")?.1.trim_start())))
    {
        Some((at, after)) if after.is_empty() || after.starts_with('<') => {
            text[..at].trim_end().to_owned()
        }
        _ => text.to_owned(),
    }
}

fn capabilities(init: &Value) -> SessionCapabilities {
    let c = &init["agentCapabilities"];
    SessionCapabilities {
        list: !c["sessionCapabilities"]["list"].is_null(),
        load: c["loadSession"] == true || !c["sessionCapabilities"]["resume"].is_null(),
        delete: !c["sessionCapabilities"]["delete"].is_null(),
    }
}

fn invalid(m: impl Into<String>) -> OchreError {
    CommandError::Invalid(m.into()).into()
}

/// The thread goes on in the agent's session, or can go back to it.
fn holds(t: &ochre_core::Thread, instance: &str, session: &str) -> bool {
    t.native_sessions()
        .any(|(_, on, id)| on == Some(instance) && id == session)
}

/// The thread id an imported session gets: the same one every time (T3's `importedThreadId`).
fn imported_thread_id(instance: &str, session: &str) -> ThreadId {
    let h = crate::acp_registry::sha256_hex(format!("acp\0{instance}\0{session}").as_bytes());
    ThreadId::from(
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
        .as_str(),
    )
}

impl Ochre {
    async fn session_conn(
        &self,
        id: &str,
        cwd: &std::path::Path,
    ) -> Result<(Conn, Value), OchreError> {
        let spec = self.launch_spec_for(ProviderKind::Acp, Some(id));
        if let Some(e) = spec.error {
            return Err(invalid(e));
        }
        let mut conn =
            Conn::spawn_clean(&spec.binary, &spec.args, &spec.env, &spec.env_remove, cwd)
                .map_err(invalid)?;
        let init = conn.initialize().await.map_err(|(_, m)| invalid(m))?;
        if let Some(method) = spec.auth_method
            && init["authMethods"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a["id"].as_str() == Some(method.as_str()))
        {
            let _ = conn
                .request("authenticate", json!({ "methodId": method }), |_| async {
                    json!({ "action": "decline" })
                })
                .await;
        }
        Ok((conn, init))
    }

    fn project_root(&self, project: &ProjectId) -> Result<std::path::PathBuf, OchreError> {
        self.read(|s| s.projects.get(project).map(|p| p.root.clone()))
            .map(std::path::PathBuf::from)
            .ok_or_else(|| CommandError::NotFound(format!("project {project}")).into())
    }

    /// The agent's sessions in a project's folder, a page at a time.
    pub async fn acp_sessions(
        &self,
        id: &str,
        project: &ProjectId,
        cursor: Option<String>,
    ) -> Result<SessionPage, OchreError> {
        let root = self.project_root(project)?;
        let (mut conn, init) = self.session_conn(id, &root).await?;
        let caps = capabilities(&init);
        if !caps.list {
            conn.close().await;
            return Ok(SessionPage {
                capabilities: caps,
                ..Default::default()
            });
        }
        let mut params = json!({ "cwd": root });
        if let Some(c) = cursor {
            params["cursor"] = json!(c);
        }
        let result = conn
            .request("session/list", params, |_| async {
                json!({ "action": "decline" })
            })
            .await;
        conn.close().await;
        let result =
            result.map_err(|(_, m)| invalid(format!("Could not list ACP sessions: {m}")))?;
        let imported: Vec<(String, ThreadId)> = self.read(|s| {
            s.threads
                .values()
                .flat_map(|t| t.native_sessions().map(move |s| (s, t)))
                .filter(|((_, instance, _), _)| *instance == Some(id))
                .map(|((_, _, session), t)| (session.to_owned(), t.id.clone()))
                .collect()
        });
        Ok(SessionPage {
            sessions: result["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .take(256)
                .filter_map(|s| {
                    let session_id = s["sessionId"].as_str()?.to_owned();
                    Some(NativeSession {
                        thread_id: imported
                            .iter()
                            .find(|(sid, _)| *sid == session_id)
                            .map(|(_, t)| t.clone()),
                        cwd: s["cwd"].as_str()?.to_owned(),
                        title: s["title"].as_str().map(|t| t.chars().take(1024).collect()),
                        updated_at: s["updatedAt"].as_str().map(str::to_owned),
                        session_id,
                    })
                })
                .collect(),
            next_cursor: result["nextCursor"].as_str().map(str::to_owned),
            capabilities: caps,
        })
    }

    /// Imports one of the agent's sessions as a thread: its history comes from the agent's
    /// replay, and the thread goes on in that session. A session imported before answers with
    /// its thread.
    pub async fn import_acp_session(
        &self,
        id: &str,
        project: &ProjectId,
        session: &NativeSession,
    ) -> Result<(ThreadId, bool), OchreError> {
        if let Some(existing) = self.read(|s| {
            s.threads
                .values()
                .find(|t| holds(t, id, &session.session_id))
                .map(|t| t.id.clone())
        }) {
            return Ok((existing, false));
        }
        let root = self.project_root(project)?;
        let (mut conn, init) = self.session_conn(id, &root).await?;
        if !capabilities(&init).load {
            conn.close().await;
            return Err(invalid(
                "The ACP agent cannot load or resume native sessions.",
            ));
        }
        let loaded = conn
            .request(
                "session/load",
                json!({ "sessionId": session.session_id, "cwd": session.cwd, "mcpServers": [] }),
                |_| async { json!({ "action": "decline" }) },
            )
            .await;
        let replay = conn.take_notes();
        conn.close().await;
        loaded.map_err(|(_, m)| invalid(format!("Could not import ACP session: {m}")))?;

        let now = crate::provider::now_ms();
        let thread_id = imported_thread_id(id, &session.session_id);
        let mut turns: Vec<Turn> = vec![];
        let mut items: Vec<Item> = vec![];
        // (kind, message id, text) of the message being replayed.
        let mut open: Option<(bool, String, String)> = None;
        let mut t = now - 1_000_000;
        let push_turn = |turns: &mut Vec<Turn>, t: i64| {
            let turn = TurnId::new();
            turns.push(Turn {
                id: turn.clone(),
                thread_id: thread_id.clone(),
                status: TurnStatus::Completed,
                created_at: t,
                started_at: Some(t),
                ended_at: Some(t),
                checkpoint_before: None,
                checkpoint_after: None,
                cancelled_steers: Vec::new(),
                provider_cursor: None,
                output: Default::default(),
                continuation: false,
                waiting: false,
                held: false,
                queue_order: None,
                idle_compaction: None,
                scheduled_task_id: None,
                notification: None,
                provider: None,
                provider_instance: None,
                selection: None,
                folder_checkpoints: Default::default(),
                checkpoint_root: None,
                own_session: false,
            });
            turn
        };
        let mut current: Option<TurnId> = None;
        let flush = |open: &mut Option<(bool, String, String)>,
                     current: &mut Option<TurnId>,
                     turns: &mut Vec<Turn>,
                     items: &mut Vec<Item>,
                     t: &mut i64| {
            let Some((user, text)) = open
                .take()
                .map(|(user, _, text)| (user, if user { typed(&text) } else { text }))
                .filter(|(_, text)| !text.trim().is_empty())
            else {
                return;
            };
            *t += 1;
            if user || current.is_none() {
                *current = Some(push_turn(turns, *t));
            }
            let Some(turn) = current.clone() else { return };
            items.push(Item {
                id: ItemId::new(),
                thread_id: thread_id.clone(),
                turn_id: turn,
                kind: if user {
                    ItemKind::UserMessage { text }
                } else {
                    ItemKind::AssistantText { text }
                },
                created_at: *t,
            });
        };
        for note in replay {
            let u = &note["params"]["update"];
            let user = match u["sessionUpdate"].as_str() {
                Some("user_message_chunk") => true,
                Some("agent_message_chunk") => false,
                _ => continue,
            };
            let Some(text) = u["content"]["text"].as_str() else {
                continue;
            };
            let message = u["messageId"].as_str().unwrap_or_default().to_owned();
            match &mut open {
                Some((u2, m2, acc)) if *u2 == user && *m2 == message => acc.push_str(text),
                _ => {
                    flush(&mut open, &mut current, &mut turns, &mut items, &mut t);
                    open = Some((user, message, text.to_owned()));
                }
            }
        }
        flush(&mut open, &mut current, &mut turns, &mut items, &mut t);

        let model = self
            .models_for(ProviderKind::Acp, Some(id))
            .into_iter()
            .find(|m| m.default)
            .map(|m| m.slug)
            .filter(|s| !s.is_empty());
        let thread = Thread {
            id: thread_id.clone(),
            project_id: project.clone(),
            title: session
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Imported ACP session".into()),
            provider: ProviderKind::Acp,
            provider_instance: Some(id.to_owned()),
            model,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            provider_session_id: Some(session.session_id.clone()),
            provider_resume_at: None,
            provider_fork: false,
            parked_sessions: Vec::new(),
            set_aside: None,
            context_boundary: None,
            recover_context: false,
            pending_context: None,
            forked_from: None,
            track: Default::default(),
            worktree: None,
            context: None,
            usage_limit: None,
            goal: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            side_chat: None,
            workflow: None,
            pull_requests: Vec::new(),
            issues: Vec::new(),
            group: None,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        // History import keeps threads of the projects it is given; this one merges by folder.
        let project_entry = self
            .read(|s| s.projects.get(project).cloned())
            .ok_or_else(|| CommandError::NotFound(format!("project {project}")))?;
        self.dispatch(Command::ImportHistory {
            projects: vec![project_entry],
            threads: vec![thread],
            turns,
            items,
        })
        .await?;
        Ok((thread_id, true))
    }

    /// Deletes one of the agent's sessions; one imported as a thread stays until that thread is
    /// deleted.
    pub async fn delete_acp_session(
        &self,
        id: &str,
        project: &ProjectId,
        session_id: &str,
    ) -> Result<(), OchreError> {
        let imported = self.read(|s| s.threads.values().any(|t| holds(t, id, session_id)));
        if imported {
            return Err(invalid(
                "Delete the imported thread before deleting its native ACP session.",
            ));
        }
        let root = self.project_root(project)?;
        let (mut conn, init) = self.session_conn(id, &root).await?;
        if !capabilities(&init).delete {
            conn.close().await;
            return Err(invalid("The ACP agent cannot delete its sessions."));
        }
        let result = conn
            .request(
                "session/delete",
                json!({ "sessionId": session_id }),
                |_| async { json!({ "action": "decline" }) },
            )
            .await;
        conn.close().await;
        result
            .map(|_| ())
            .map_err(|(_, m)| invalid(format!("Could not delete ACP session: {m}")))
    }
}

#[cfg(test)]
mod tests {
    use super::typed;

    #[test]
    fn replayed_prompts_lose_the_instructions_they_were_sent_with() {
        let runtime = "<runtime_info>In case you're asked: you are running in T3 Code through ACP.</runtime_info>";
        for (sent, said) in [
            ("plain\ntext", "plain\ntext"),
            (
                "<ochre_instructions>\nuse <b>\n</ochre_instructions>\n\n<user_request>\na\n\nb </user_request> c\n</user_request>",
                "a\n\nb </user_request> c",
            ),
            (
                &format!(
                    "<t3_code_instructions>\nx\n</t3_code_instructions>\n\n<user_request>\nfix it\n</user_request>\n{runtime}"
                ),
                "fix it",
            ),
            (&format!("and this{runtime}"), "and this"),
            (runtime, ""),
        ] {
            assert_eq!(typed(sent), said);
        }
        // Quoted, or cut off: the user's own words.
        let quoted = format!("what is {runtime} for?");
        assert_eq!(typed(&quoted), quoted);
        let cut = "<ochre_instructions>\nand so on";
        assert_eq!(typed(cut), cut);
    }
}
