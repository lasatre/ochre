//! Thread commands as the window names them: one typed call per wire method, so a page reads
//! like the facade call it replaced and a second client (the browser) shares the wording.

use crate::client::{Client, ClientError};
use ochre_core::{
    IdleCompaction, ItemId, PermissionMode, ProviderSelection, RequestDecision, RequestId, Shelf,
    ThreadGroup, ThreadId, TurnId, merge::SourcePoint,
};
use ochre_wire::method;
use ochre_wire::threads::{
    AnswerFile, AnswerParams, ArchiveParams, AutoResumeParams, CompactionParams, ForkParams,
    GroupEditParams, GroupSetParams, ImplementParams, LaunchParams, LaunchThread, Launched,
    MergeBackParams, MoveWorkspaceParams, MovedWorkspace, NewWorktree, QueuedParams, RenameParams,
    RewindReport, RollbackParams, SecretAnswer, SecretAnswerParams, SendToParams, SetShelfParams,
    SettingsParams, ShelfAction, ShelveParams, SideChatParams, StorePastedParams, SwitchParams,
    TaskCancelParams, ToolOverridesParams, WorkspaceCheck, WorkspaceTarget,
};
use ochre_wire::{Empty, RespondParams, SendParams, ThreadParams, WorkspaceMissing};
use std::collections::BTreeMap;

fn thread(id: &ThreadId) -> ThreadParams {
    ThreadParams {
        thread_id: id.clone(),
    }
}

/// A new thread's agent, model and effort.
pub(crate) type NewThreadModel = (ochre_core::ProviderKind, Option<String>, Option<String>);

fn message(id: &ThreadId, text: &str) -> SendParams {
    SendParams {
        thread_id: id.clone(),
        text: text.to_owned(),
    }
}

impl Client {
    pub async fn send_message(
        &self,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<TurnId, ClientError> {
        let sent = self.call::<method::Send>(message(thread_id, text)).await?;
        Ok(sent.turn_id)
    }

    /// A thread as the host holds it now; `None` when there is none. For the threads nobody
    /// watches (a watched thread is read from the replica).
    pub async fn read_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<ochre_wire::ThreadView>, ClientError> {
        match self.call::<method::ReadThread>(thread(thread_id)).await {
            Ok(view) => Ok(Some(view)),
            Err(ClientError::Wire(error)) if error.code == "not-found" => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// Answers an approval or a question request.
    pub async fn respond(
        &self,
        request_id: &RequestId,
        decision: RequestDecision,
    ) -> Result<(), ClientError> {
        self.call::<method::RespondRequest>(RespondParams {
            request_id: request_id.clone(),
            decision,
        })
        .await
        .map(|_| ())
    }

    pub async fn send_fresh(
        &self,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<TurnId, ClientError> {
        let sent = self
            .call::<method::ThreadSendFresh>(message(thread_id, text))
            .await?;
        Ok(sent.turn_id)
    }

    /// A message that also moves the thread to another provider or model.
    pub async fn send_to(
        &self,
        thread_id: &ThreadId,
        text: &str,
        selection: ProviderSelection,
    ) -> Result<TurnId, ClientError> {
        let sent = self
            .call::<method::ThreadSendTo>(SendToParams {
                thread_id: thread_id.clone(),
                text: text.to_owned(),
                selection,
            })
            .await?;
        Ok(sent.turn_id)
    }

    pub async fn steer(&self, thread_id: &ThreadId, text: &str) -> Result<(), ClientError> {
        self.call::<method::ThreadSteer>(message(thread_id, text))
            .await
            .map(|_| ())
    }

    pub async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::ThreadInterrupt>(thread(thread_id))
            .await
            .map(|_| ())
    }

    pub async fn send_idle_compaction(
        &self,
        thread_id: &ThreadId,
        kind: IdleCompaction,
    ) -> Result<TurnId, ClientError> {
        let sent = self
            .call::<method::ThreadIdleCompaction>(CompactionParams {
                thread_id: thread_id.clone(),
                kind,
            })
            .await?;
        Ok(sent.turn_id)
    }

    pub async fn implement_plan(
        &self,
        thread_id: &ThreadId,
        mode: PermissionMode,
    ) -> Result<TurnId, ClientError> {
        let sent = self
            .call::<method::PlanImplement>(ImplementParams {
                thread_id: thread_id.clone(),
                mode,
            })
            .await?;
        Ok(sent.turn_id)
    }

    pub async fn respond_answer(
        &self,
        request_id: &RequestId,
        answers: BTreeMap<String, String>,
        files: BTreeMap<String, Vec<AnswerFile>>,
    ) -> Result<(), ClientError> {
        self.call::<method::RequestAnswer>(AnswerParams {
            request_id: request_id.clone(),
            answers,
            files,
        })
        .await
        .map(|_| ())
    }

    pub async fn answer_secret_request(
        &self,
        item_id: &ItemId,
        answer: SecretAnswer,
    ) -> Result<(), ClientError> {
        self.call::<method::SecretAnswerMethod>(SecretAnswerParams {
            item_id: item_id.clone(),
            answer,
        })
        .await
        .map(|_| ())
    }

    /// Saves a key pasted in the composer in a private file on the host; returns its path.
    pub async fn store_pasted_secret(
        &self,
        thread_id: Option<&ThreadId>,
        value: &str,
    ) -> Result<String, ClientError> {
        self.call::<method::SecretStorePasted>(StorePastedParams {
            thread_id: thread_id.cloned(),
            value: value.to_owned(),
        })
        .await
        .map(|stored| stored.file)
    }

    pub async fn cancel_queued(&self, turn_id: &TurnId) -> Result<(), ClientError> {
        self.call::<method::QueuedCancel>(QueuedParams {
            turn_id: turn_id.clone(),
        })
        .await
        .map(|_| ())
    }

    pub async fn send_queued_now(&self, turn_id: &TurnId) -> Result<(), ClientError> {
        self.call::<method::QueuedSendNow>(QueuedParams {
            turn_id: turn_id.clone(),
        })
        .await
        .map(|_| ())
    }

    pub async fn resume_queue(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::QueueResume>(thread(thread_id))
            .await
            .map(|_| ())
    }

    pub async fn launch_thread(
        &self,
        launch: LaunchThread,
        worktree: Option<NewWorktree>,
        thread_id: Option<ThreadId>,
    ) -> Result<Launched, ClientError> {
        self.launch_thread_in_group(launch, worktree, thread_id, None)
            .await
    }

    /// A new thread that starts in a group ("New thread in group").
    pub async fn launch_thread_in_group(
        &self,
        launch: LaunchThread,
        worktree: Option<NewWorktree>,
        thread_id: Option<ThreadId>,
        group: Option<ThreadGroup>,
    ) -> Result<Launched, ClientError> {
        self.call::<method::ThreadLaunch>(LaunchParams {
            launch,
            worktree,
            thread_id,
            group,
        })
        .await
    }

    /// Whether threads can be put in groups on this host; a client hides groups while they
    /// cannot. Read with the slices, also by a session that may not read the settings.
    pub fn thread_groups_enabled(&self) -> bool {
        self.slices().thread_groups
    }

    /// Puts the thread in `group` or takes it out. `seen` is the group the page showed it in: a
    /// thread that changed groups since keeps its newer one, and the call fails.
    pub async fn set_thread_group(
        &self,
        thread_id: &ThreadId,
        group: Option<ThreadGroup>,
        seen: Option<ThreadGroup>,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadGroupSet>(GroupSetParams {
            thread_id: thread_id.clone(),
            group,
            expected: Some(seen),
        })
        .await
        .map(|_| ())
    }

    /// Renames a group, changes its icon, or ungroups its threads (`None`).
    pub async fn edit_thread_group(
        &self,
        group_id: &str,
        group: Option<ThreadGroup>,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadGroupEdit>(GroupEditParams {
            group_id: group_id.to_owned(),
            group,
        })
        .await
        .map(|_| ())
    }

    pub async fn move_thread_workspace(
        &self,
        thread_id: &ThreadId,
        target: WorkspaceTarget,
    ) -> Result<MovedWorkspace, ClientError> {
        self.call::<method::ThreadMoveWorkspace>(MoveWorkspaceParams {
            thread_id: thread_id.clone(),
            target,
        })
        .await
    }

    /// The missing folder that pauses sending in this thread, from what the client holds. Before
    /// showing the warning ask [`Self::check_thread_workspace`]: the folder may be back.
    pub fn missing_workspace(&self, thread_id: &ThreadId) -> Option<WorkspaceMissing> {
        self.replica(|replica| replica.missing_workspace(thread_id).cloned())
    }

    /// "Check again".
    pub async fn check_thread_workspace(
        &self,
        thread_id: &ThreadId,
    ) -> Result<WorkspaceCheck, ClientError> {
        self.call::<method::ThreadWorkspaceCheck>(thread(thread_id))
            .await
    }

    pub async fn fork_thread(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        title: &str,
    ) -> Result<ThreadId, ClientError> {
        let made = self
            .call::<method::ThreadFork>(ForkParams {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                title: title.to_owned(),
            })
            .await?;
        Ok(made.thread_id)
    }

    pub async fn start_side_chat(
        &self,
        parent: &ThreadId,
        message: Option<&str>,
        model: Option<&str>,
    ) -> Result<ThreadId, ClientError> {
        let made = self
            .call::<method::ThreadSideChat>(SideChatParams {
                parent: parent.clone(),
                message: message.map(str::to_owned),
                model: model.map(str::to_owned),
            })
            .await?;
        Ok(made.thread_id)
    }

    pub async fn rename_thread(
        &self,
        thread_id: &ThreadId,
        title: &str,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadRename>(RenameParams {
            thread_id: thread_id.clone(),
            title: title.to_owned(),
        })
        .await
        .map(|_| ())
    }

    /// The title the host's text generator wrote.
    pub async fn regenerate_title(&self, thread_id: &ThreadId) -> Result<String, ClientError> {
        let titled = self
            .call::<method::ThreadRegenerateTitle>(thread(thread_id))
            .await?;
        Ok(titled.title)
    }

    pub async fn set_archived(
        &self,
        thread_id: &ThreadId,
        archived: bool,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadArchive>(ArchiveParams {
            thread_id: thread_id.clone(),
            archived,
        })
        .await
        .map(|_| ())
    }

    pub async fn mark_unread(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::ThreadMarkUnread>(thread(thread_id))
            .await
            .map(|_| ())
    }

    pub async fn visit_thread(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::ThreadVisit>(thread(thread_id))
            .await
            .map(|_| ())
    }

    pub async fn shelve(
        &self,
        thread_id: &ThreadId,
        action: ShelfAction,
    ) -> Result<Shelf, ClientError> {
        self.call::<method::ThreadShelve>(ShelveParams {
            thread_id: thread_id.clone(),
            action,
        })
        .await
    }

    pub async fn set_shelf(&self, thread_id: &ThreadId, shelf: Shelf) -> Result<(), ClientError> {
        self.call::<method::ThreadSetShelf>(SetShelfParams {
            thread_id: thread_id.clone(),
            shelf,
        })
        .await
        .map(|_| ())
    }

    pub async fn delete_thread(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::ThreadDelete>(thread(thread_id))
            .await
            .map(|_| ())
    }

    /// Deletes a thread nothing was said in; `false` when it has turns and stays.
    pub async fn delete_thread_if_unused(&self, thread_id: &ThreadId) -> Result<bool, ClientError> {
        let deleted = self
            .call::<method::ThreadDeleteIfUnused>(thread(thread_id))
            .await?;
        Ok(deleted.deleted)
    }

    pub async fn set_thread_settings(
        &self,
        thread_id: &ThreadId,
        model: Option<String>,
        model_options: BTreeMap<String, String>,
        permission_mode: PermissionMode,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadSetSettings>(SettingsParams {
            thread_id: thread_id.clone(),
            model,
            model_options,
            permission_mode,
        })
        .await
        .map(|_| ())
    }

    pub async fn set_thread_tool_overrides(
        &self,
        thread_id: &ThreadId,
        overrides: ochre_core::ToolOverrides,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadToolOverrides>(ToolOverridesParams {
            thread_id: thread_id.clone(),
            overrides,
        })
        .await
        .map(|_| ())
    }

    pub async fn set_auto_resume(&self, thread_id: &ThreadId, on: bool) -> Result<(), ClientError> {
        self.call::<method::ThreadAutoResume>(AutoResumeParams {
            thread_id: thread_id.clone(),
            on,
        })
        .await
        .map(|_| ())
    }

    pub async fn switch_provider(
        &self,
        thread_id: &ThreadId,
        selection: ProviderSelection,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadSwitchProvider>(SwitchParams {
            thread_id: thread_id.clone(),
            selection,
        })
        .await
        .map(|_| ())
    }

    pub async fn disconnect_session(&self, thread_id: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::ThreadDisconnect>(thread(thread_id))
            .await
            .map(|_| ())
    }

    pub async fn rollback_report(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        restore_files: bool,
    ) -> Result<RewindReport, ClientError> {
        self.call::<method::ThreadRollback>(RollbackParams {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            restore_files,
        })
        .await
    }

    pub async fn merge_back(
        &self,
        source: &ThreadId,
        target: &ThreadId,
        point: Option<SourcePoint>,
    ) -> Result<(), ClientError> {
        self.call::<method::ThreadMergeBack>(MergeBackParams {
            source: source.clone(),
            target: target.clone(),
            point,
        })
        .await
        .map(|_| ())
    }

    pub async fn task_cancel(&self, parent: &ThreadId, task: &ThreadId) -> Result<(), ClientError> {
        self.call::<method::TaskCancel>(TaskCancelParams {
            parent: parent.clone(),
            task: task.clone(),
        })
        .await
        .map(|_| ())
    }

    /// What a new thread starts with: the project's agent and model, or the fallback while the
    /// default agent is out of usage. The desktop's own window waits for the host, so ask when a
    /// draft opens, not per frame. A browser page and a window on a paired machine never wait: they
    /// answer with what the host said last time (the saved defaults the first time) and ask again
    /// for the next draft.
    pub fn new_thread_model(&self, project: Option<&ochre_core::ProjectId>) -> NewThreadModel {
        #[cfg(not(target_arch = "wasm32"))]
        if self.may_wait() {
            return self.new_thread_model_now(project);
        }
        let key = project.cloned();
        let last = self
            .inner
            .new_thread_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        let (client, ask) = (self.clone(), key);
        self.spawn(async move {
            let params = ochre_wire::threads::NewThreadModelParams {
                project: ask.clone(),
            };
            if let Ok(chosen) = client.call::<method::NewThreadModelMethod>(params).await {
                client
                    .inner
                    .new_thread_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ask, (chosen.provider, chosen.model, chosen.effort));
            }
        });
        last.unwrap_or_else(|| {
            let settings = self.settings();
            (
                settings.default_provider,
                settings.default_model.clone(),
                settings.default_effort.clone(),
            )
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn new_thread_model_now(&self, project: Option<&ochre_core::ProjectId>) -> NewThreadModel {
        let asked = self.call_bounded::<method::NewThreadModelMethod>(
            ochre_wire::threads::NewThreadModelParams {
                project: project.cloned(),
            },
        );
        match asked {
            Ok(chosen) => (chosen.provider, chosen.model, chosen.effort),
            Err(_) => {
                let settings = self.settings();
                (
                    settings.default_provider,
                    settings.default_model.clone(),
                    settings.default_effort.clone(),
                )
            }
        }
    }

    /// Starts the sign-in of the thread's agent to an MCP server: the page to approve on, or
    /// `None` when it is signed in already.
    pub async fn mcp_sign_in(
        &self,
        thread_id: &ThreadId,
        server: &str,
    ) -> Result<Option<String>, ClientError> {
        let page = self
            .call::<method::ThreadMcpSignIn>(ochre_wire::threads::McpSignInParams {
                thread_id: thread_id.clone(),
                server: server.to_owned(),
            })
            .await?;
        Ok(page.url)
    }

    /// Whether the thread's provider session is running (T3's `canDetachThreadProviderSession`).
    pub async fn has_live_session(&self, thread_id: &ThreadId) -> Result<bool, ClientError> {
        let flag = self
            .call::<method::ThreadHasLiveSession>(thread(thread_id))
            .await?;
        Ok(flag.value)
    }

    /// The tool approvals the tasks, subagents and side chats under a thread wait on, each with
    /// the title of the thread that asks.
    pub async fn family_requests(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<(String, ochre_core::Request)>, ClientError> {
        let found = self
            .call::<method::ThreadFamilyRequests>(thread(thread_id))
            .await?;
        Ok(found
            .requests
            .into_iter()
            .map(|f| (f.title, f.request))
            .collect())
    }

    /// T3's thread search: titles first, then messages, in the threads of any of `projects`
    /// (all when empty).
    pub async fn search_threads(
        &self,
        query: &str,
        projects: &[ochre_core::ProjectId],
    ) -> Result<Vec<ochre_wire::thread_search::Match>, ClientError> {
        let found = self
            .call::<method::ThreadSearch>(ochre_wire::thread_search::SearchParams {
                query: query.to_owned(),
                projects: projects.to_vec(),
            })
            .await?;
        Ok(found.matches)
    }

    /// Whether a rewind of this thread may restore files: it works in a worktree of its own.
    pub async fn restore_isolated(&self, thread_id: &ThreadId) -> Result<bool, ClientError> {
        let flag = self
            .call::<method::ThreadRestoreIsolated>(thread(thread_id))
            .await?;
        Ok(flag.value)
    }

    /// The thread's worktree folder when no other thread uses it, with what is saved only there.
    pub async fn sole_worktree(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ochre_wire::threads::SoleWorktree, ClientError> {
        self.call::<method::ThreadSoleWorktree>(thread(thread_id))
            .await
    }

    /// The next message the provider predicted for the thread.
    pub async fn prompt_suggestion(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<ochre_wire::threads::PromptSuggestion>, ClientError> {
        let read = self
            .call::<method::PromptSuggestionRead>(thread(thread_id))
            .await?;
        Ok(read.suggestion)
    }

    /// The `ochre://` prompt links waiting for the owner's window.
    pub async fn take_prompt_links(&self) -> Result<Vec<String>, ClientError> {
        let taken = self.call::<method::PromptLinksTake>(Empty {}).await?;
        Ok(taken.urls)
    }
}
