use crate::event::{Command, CommandError, Decision, Effect, Event};
use crate::handoff;
use crate::merge;
use crate::model::*;
use crate::queue;
use crate::scheduled_session;
use crate::side_chat;
use crate::state::State;
use crate::thread_group;
use crate::workspace;

/// Decides the events and effects of a command from current state. Pure: no I/O, no clock
/// (`now` is passed in).
pub fn decide(state: &State, command: &Command, now: Millis) -> Result<Decision, CommandError> {
    let mut d = Decision::default();
    match command {
        Command::CreateProject {
            project_id,
            name,
            root,
        } => {
            if state.projects.contains_key(project_id) {
                return Err(CommandError::Conflict(format!(
                    "project {project_id} exists"
                )));
            }
            if root.trim().is_empty() {
                return Err(CommandError::Invalid("project root is empty".into()));
            }
            if state.projects.values().any(|p| same_path(&p.root, root)) {
                return Err(CommandError::Conflict(format!(
                    "a project already uses {root}"
                )));
            }
            let name = if name.trim().is_empty() {
                default_project_name(root)
            } else {
                name.trim().to_owned()
            };
            d.events.push(Event::ProjectCreated {
                project: Project {
                    id: project_id.clone(),
                    name,
                    root: root.clone(),
                    created_at: now,
                    scripts: Vec::new(),
                    pinned_at: None,
                    archived_at: None,
                    icon: None,
                    favicon_path: None,
                    tracked_folders: Vec::new(),
                },
            });
        }
        Command::UpdateProject { project_id, patch } => {
            let mut p = project(state, project_id)?.clone();
            if let Some(name) = &patch.name {
                let name = name.trim();
                if name.is_empty() {
                    return Err(CommandError::Invalid("Project name is required.".into()));
                }
                p.name = name.to_owned();
            }
            if let Some(root) = &patch.root {
                let root = root.trim();
                if root.is_empty() {
                    return Err(CommandError::Invalid(
                        "The project folder is required.".into(),
                    ));
                }
                if state
                    .projects
                    .values()
                    .any(|other| other.id != p.id && same_path(&other.root, root))
                {
                    return Err(CommandError::Conflict(format!(
                        "a project already uses {root}"
                    )));
                }
                p.root = root.to_owned();
            }
            if let Some(pinned) = patch.pinned {
                p.pinned_at = if pinned {
                    p.pinned_at.or(Some(now))
                } else {
                    None
                };
            }
            if let Some(archived) = patch.archived {
                p.archived_at = if archived {
                    p.archived_at.or(Some(now))
                } else {
                    None
                };
            }
            if let Some(icon) = &patch.icon {
                if let Some(icon) = icon {
                    check_icon(icon)?;
                }
                p.icon = icon.clone();
            }
            if let Some(path) = &patch.favicon_path {
                p.favicon_path = path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if p.favicon_path.as_ref().is_some_and(|s| s.len() > 1024) {
                    return Err(CommandError::Invalid("The icon path is too long.".into()));
                }
            }
            if !patch.untrack_folders.is_empty() {
                p.tracked_folders.retain(|f| {
                    !patch
                        .untrack_folders
                        .iter()
                        .any(|path| same_path(&f.path, path))
                });
            }
            for folder in &patch.track_folders {
                let path = folder.path.trim();
                if path.is_empty() {
                    return Err(CommandError::Invalid("A folder path is required.".into()));
                }
                if same_path(path, &p.root) {
                    return Err(CommandError::Invalid(
                        "The project folder is already part of the project.".into(),
                    ));
                }
                if p.tracked_folders.iter().any(|f| same_path(&f.path, path)) {
                    continue;
                }
                let name: String = folder.name.trim().chars().take(128).collect();
                let name = if name.is_empty() {
                    path.trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(path)
                        .to_owned()
                } else {
                    name
                };
                p.tracked_folders.push(TrackedFolder {
                    path: path.to_owned(),
                    name,
                });
            }
            if p.tracked_folders.len() > PROJECT_TRACKED_FOLDERS_MAX {
                return Err(CommandError::Invalid(format!(
                    "A project tracks at most {PROJECT_TRACKED_FOLDERS_MAX} folders."
                )));
            }
            d.events.push(Event::ProjectUpdated { project: p });
        }
        Command::SetProjectScripts {
            project_id,
            scripts,
        } => {
            project(state, project_id)?;
            // T3's `T3_PROJECT_FILE_MAX_SCRIPTS`.
            if scripts.len() > 50 {
                return Err(CommandError::Invalid(
                    "A project can have at most 50 actions.".into(),
                ));
            }
            let mut clean: Vec<ProjectScript> = Vec::new();
            for script in scripts {
                let name = script.name.trim();
                let command = script.command.trim();
                if name.is_empty() {
                    return Err(CommandError::Invalid("Name is required.".into()));
                }
                if command.is_empty() {
                    return Err(CommandError::Invalid("Command is required.".into()));
                }
                let id = if script.id.trim().is_empty()
                    || normalize_script_id(&script.id) != script.id
                    || clean.iter().any(|s| s.id == script.id)
                {
                    next_script_id(name, clean.iter().map(|s| s.id.as_str()))
                } else {
                    script.id.clone()
                };
                clean.push(ProjectScript {
                    id,
                    name: name.to_owned(),
                    command: command.to_owned(),
                    icon: script.icon,
                    // T3 keeps the setup role on one action: the first that claims it.
                    run_on_worktree_create: script.run_on_worktree_create
                        && !clean.iter().any(|s| s.run_on_worktree_create),
                    keybinding: script
                        .keybinding
                        .as_deref()
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .map(str::to_owned),
                    // As the setup role, the settle role goes to the first action claiming it.
                    wait_for_setup: script.wait_for_setup && script.run_on_worktree_create,
                    run_on_settle: script.run_on_settle && !clean.iter().any(|s| s.run_on_settle),
                    stop_on_settle: script.stop_on_settle,
                    preview_url: script
                        .preview_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .map(str::to_owned),
                    auto_open_preview: script.auto_open_preview
                        && script
                            .preview_url
                            .as_deref()
                            .is_some_and(|u| !u.trim().is_empty()),
                });
            }
            if clean.len() > 50 {
                return Err(CommandError::Invalid(
                    "A project has at most 50 actions.".into(),
                ));
            }
            d.events.push(Event::ProjectScriptsSet {
                project_id: project_id.clone(),
                scripts: clean,
            });
        }
        Command::DeleteProject { project_id } => {
            let root = project(state, project_id)?.root.clone();
            for t in state.threads_of(project_id) {
                d.effects.push(Effect::StopSession {
                    thread_id: t.id.clone(),
                });
                d.effects.push(Effect::DeleteCheckpoints {
                    thread_id: t.id.clone(),
                    root: root.clone(),
                });
                delete_left_checkpoints(state, &t.id, &mut d);
                if let Some(w) = &t.worktree {
                    d.effects.push(Effect::RemoveWorktree {
                        repo: root.clone(),
                        path: w.path.clone(),
                        task_folder: w.task_folder.clone(),
                    });
                }
                d.events.push(Event::ThreadDeleted {
                    thread_id: t.id.clone(),
                });
            }
            d.events.push(Event::ProjectDeleted {
                project_id: project_id.clone(),
            });
        }
        Command::CreateThread {
            thread_id,
            project_id,
            title,
            provider,
            provider_instance,
            model,
            permission_mode,
            worktree,
            model_options,
            delegated_from,
            group,
        } => {
            project(state, project_id)?;
            if state.threads.contains_key(thread_id) {
                return Err(CommandError::Conflict(format!("thread {thread_id} exists")));
            }
            let title = if title.trim().is_empty() {
                "New thread".to_owned()
            } else {
                title.trim().to_owned()
            };
            d.events.push(Event::ThreadUpserted {
                thread: Thread {
                    id: thread_id.clone(),
                    project_id: project_id.clone(),
                    title,
                    provider: *provider,
                    provider_instance: provider_instance.clone(),
                    model: normalize_model(model.as_deref()),
                    model_options: model_options.clone(),
                    permission_mode: *permission_mode,
                    provider_session_id: None,
                    provider_resume_at: None,
                    provider_fork: false,
                    parked_sessions: Vec::new(),
                    set_aside: None,
                    context_boundary: None,
                    recover_context: false,
                    pending_context: None,
                    forked_from: None,
                    track: ThreadTrack {
                        visited_at: Some(now),
                        ..Default::default()
                    },
                    worktree: worktree.clone(),
                    context: None,
                    usage_limit: None,
                    goal: None,
                    shelf: Default::default(),
                    tool_overrides: Default::default(),
                    delegated_from: delegated_from.clone(),
                    provider_subagent: None,
                    side_chat: None,
                    workflow: None,
                    pull_requests: Vec::new(),
                    issues: Vec::new(),
                    group: group.clone(),
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
            });
        }
        Command::RenameThread { thread_id, title } => {
            let mut t = thread(state, thread_id)?.clone();
            let title = title.trim();
            if title.is_empty() {
                return Err(CommandError::Invalid("title is empty".into()));
            }
            t.title = title.to_owned();
            if let Some(side) = t.side_chat.as_mut() {
                side.title_from_first_message = false;
            }
            t.updated_at = now;
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::SetThreadSettings {
            thread_id,
            model,
            permission_mode,
            model_options,
        } => {
            let before = thread(state, thread_id)?;
            let mut t = before.clone();
            t.model = normalize_model(model.as_deref());
            t.model_options = model_options.clone();
            t.permission_mode = *permission_mode;
            if &t == before {
                return Ok(d);
            }
            if t.permission_mode != before.permission_mode && state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(MODE_DURING_TURN.into()));
            }
            t.updated_at = now;
            d.effects.push(Effect::ApplySettings {
                thread_id: thread_id.clone(),
            });
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::SetWorktreeBranch { thread_id, branch } => {
            let mut t = thread(state, thread_id)?.clone();
            let Some(w) = t.worktree.as_mut() else {
                return Err(CommandError::Invalid("the thread has no worktree".into()));
            };
            if w.branch != *branch {
                w.branch = branch.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::SetThreadWorktree {
            thread_id,
            worktree,
        } => {
            if state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(
                    "Stop the current turn to switch worktrees.".into(),
                ));
            }
            let mut t = thread(state, thread_id)?.clone();
            if t.worktree != *worktree {
                t.worktree = worktree.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
                d.effects.push(Effect::StopSession {
                    thread_id: thread_id.clone(),
                });
            }
        }
        Command::SetTaskFolder {
            thread_id,
            task_folder,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            let Some(w) = t.worktree.as_mut() else {
                return Err(CommandError::Invalid("the thread has no worktree".into()));
            };
            if w.task_folder.as_ref() != Some(task_folder) {
                w.task_folder = Some(task_folder.clone());
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::MoveThreadWorkspace {
            thread_id,
            project_id,
            worktree,
            expected_project_id,
            expected_worktree,
        } => {
            let to = workspace::Move {
                thread_id,
                project_id,
                worktree: worktree.as_ref(),
                expected_project_id,
                expected_worktree: expected_worktree.as_deref(),
            };
            workspace::move_thread(state, to, now, &mut d)?;
        }
        Command::RepairProjectRoot {
            project_id,
            thread_id,
            root,
            expected_root,
        } => {
            return workspace::repair_project(
                state,
                project_id,
                thread_id,
                root,
                expected_root,
                now,
            );
        }
        Command::SetThreadGroup {
            thread_id,
            group,
            expected,
        } => thread_group::set(
            state,
            thread_id,
            group.as_ref(),
            expected.as_ref(),
            now,
            &mut d,
        )?,
        Command::EditThreadGroup { group_id, group } => {
            thread_group::edit(state, group_id, group.as_ref(), &mut d)?;
        }
        Command::JoinSpawnedThread { parent, child } => {
            thread_group::join_spawned(state, parent, child, now, &mut d)?;
        }
        Command::AdoptThreadFolder {
            thread_id,
            project_id,
        } => {
            let reject = |why: String| CommandError::Conflict(format!("Thread {thread_id} {why}"));
            let mut t = thread(state, thread_id)?.clone();
            if t.side_chat.is_some() {
                return Err(reject("is a side chat and cannot change projects.".into()));
            }
            if state.has_unfinished_work(thread_id) {
                return Err(reject(
                    "still has work in progress. Finish or stop it first.".into(),
                ));
            }
            let Some(target) = state.projects.get(project_id) else {
                return Err(reject(format!(
                    "cannot move to missing project {project_id}."
                )));
            };
            // The thread always lands in the project root, so the move must not change its cwd.
            if !state
                .thread_cwd(thread_id)
                .is_some_and(|cwd| same_path(&cwd, &target.root))
            {
                return Err(reject(format!("does not work in {}.", target.root)));
            }
            if t.project_id != *project_id || t.worktree.is_some() {
                t.project_id = project_id.clone();
                t.worktree = None;
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::LinkThreadWorkflow { thread_id, link } => {
            let mut t = thread(state, thread_id)?.clone();
            t.workflow = Some(link.clone());
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::SetThreadShelf { thread_id, shelf } => {
            let mut t = thread(state, thread_id)?.clone();
            if &t.shelf != shelf {
                t.shelf = shelf.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::StartProviderSubagent {
            parent_thread_id,
            child_thread_id,
            tool_use_id,
            native_id,
            title,
            turn_id,
            item_id,
            prompt,
        } => {
            let parent = thread(state, parent_thread_id)?;
            if state.open_turn(child_thread_id).is_some() {
                return Ok(d);
            }
            let child = match state.threads.get(child_thread_id) {
                Some(c) => {
                    let mut c = c.clone();
                    c.permission_mode = parent.permission_mode;
                    c
                }
                None => {
                    let mut c = parent.clone();
                    c.id = child_thread_id.clone();
                    c.title = if title.trim().is_empty() {
                        format!("{} subagent", parent.title)
                    } else {
                        title.trim().to_owned()
                    };
                    c.provider_session_id = None;
                    c.provider_resume_at = None;
                    c.provider_fork = false;
                    c.parked_sessions = Vec::new();
                    c.set_aside = None;
                    c.context_boundary = None;
                    c.recover_context = false;
                    c.forked_from = None;
                    c.context = None;
                    c.usage_limit = None;
                    c.goal = None;
                    c.shelf = Default::default();
                    c.tool_overrides = Default::default();
                    c.delegated_from = None;
                    c.archived = false;
                    c.created_at = now;
                    c.side_chat = None;
                    c.provider_subagent = Some(ProviderSubagent {
                        parent_thread_id: parent_thread_id.clone(),
                        tool_use_id: tool_use_id.clone(),
                        native_id: native_id.clone(),
                    });
                    c
                }
            };
            let mut child = child;
            child.updated_at = now;
            d.events.push(Event::ThreadUpserted { thread: child });
            d.events.push(Event::TurnUpserted {
                turn: Turn {
                    id: turn_id.clone(),
                    thread_id: child_thread_id.clone(),
                    status: TurnStatus::Running,
                    created_at: now,
                    started_at: Some(now),
                    ended_at: None,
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
                    provider: Some(parent.provider),
                    provider_instance: parent.provider_instance.clone(),
                    selection: None,
                    folder_checkpoints: Default::default(),
                    checkpoint_root: None,
                    own_session: false,
                },
            });
            if !prompt.trim().is_empty() {
                d.events.push(Event::ItemUpserted {
                    item: Item {
                        id: item_id.clone(),
                        thread_id: child_thread_id.clone(),
                        turn_id: turn_id.clone(),
                        kind: ItemKind::UserMessage {
                            text: prompt.clone(),
                        },
                        created_at: now,
                    },
                });
            }
        }
        Command::OpenSecretRequest { item } => {
            if state.items.contains_key(&item.id) {
                return Ok(d);
            }
            let turn = turn(state, &item.turn_id)?;
            if !turn.status.is_open() {
                return Err(CommandError::Conflict(format!(
                    "turn {} has ended",
                    turn.id
                )));
            }
            d.events.push(Event::ItemUpserted { item: item.clone() });
        }
        Command::CloseSecretRequest { item_id, status } => {
            let Some(item) = state.items.get(item_id) else {
                return Err(CommandError::NotFound(format!("item {item_id}")));
            };
            let ItemKind::SecretRequest {
                status: SecretStatus::Pending,
                ..
            } = &item.kind
            else {
                return Ok(d);
            };
            let mut item = item.clone();
            if let ItemKind::SecretRequest { status: s, .. } = &mut item.kind {
                *s = *status;
            }
            // T3: saving a secret wakes a snoozed thread.
            if *status == SecretStatus::Saved
                && let Some(t) = state.threads.get(&item.thread_id)
                && t.shelf.snooze.is_some()
            {
                let mut t = t.clone();
                t.shelf = t.shelf.woken();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
            d.events.push(Event::ItemUpserted { item });
        }
        Command::SetDelegation {
            thread_id,
            delegation,
        } => {
            let before = thread(state, thread_id)?;
            let mut t = before.clone();
            t.delegated_from = Some(delegation.clone());
            if delegation.delivered {
                keep_waiting_follow_ups(state, &mut t);
            }
            if &t != before {
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::OweTaskResult { thread_id, turn_id } => {
            let mut t = thread(state, thread_id)?.clone();
            let Some(delegation) = t.delegated_from.as_mut() else {
                return Err(CommandError::Invalid("the thread is no task".into()));
            };
            delegation.wake = true;
            delegation.delivered = false;
            t.track.task.wakes.clear();
            t.track
                .task
                .follow_ups
                .retain(|id| state.turns.contains_key(id));
            t.track.task.follow_ups.extend(turn_id.clone());
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::WakeParent {
            thread_id,
            steer,
            turn_id,
            item_id,
            text,
            notification,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            let Some(delegation) = t.delegated_from.as_mut() else {
                return Err(CommandError::Invalid("the thread is no task".into()));
            };
            delegation.delivered = true;
            let parent = delegation.parent_thread_id.clone();
            keep_waiting_follow_ups(state, &mut t);
            if *steer {
                let steer = Command::SteerMessage {
                    thread_id: parent,
                    item_id: item_id.clone(),
                    text: text.clone(),
                    by_user: false,
                    notification: Some(notification.clone()),
                };
                let mut sent = decide(state, &steer, now)?;
                sent.events.push(Event::ThreadUpserted { thread: t });
                return Ok(sent);
            }
            t.track.task.wakes.push(turn_id.clone());
            let since = t.created_at;
            let mut sent = send_message(
                state,
                &Command::SendMessage {
                    thread_id: parent,
                    turn_id: turn_id.clone(),
                    item_id: item_id.clone(),
                    text: text.clone(),
                    scheduled_task_id: None,
                    notification: Some(notification.clone()),
                    selection: None,
                    output_schema: None,
                },
                now,
                SentAs::Report { since },
            )?;
            sent.events.push(Event::ThreadUpserted { thread: t });
            return Ok(sent);
        }
        Command::SetThreadPullRequests {
            thread_id,
            pull_requests,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if &t.pull_requests != pull_requests {
                t.pull_requests = pull_requests.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::SetThreadIssues { thread_id, issues } => {
            let mut t = thread(state, thread_id)?.clone();
            if &t.issues != issues {
                t.issues = issues.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::SetThreadToolOverrides {
            thread_id,
            overrides,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if &t.tool_overrides == overrides {
                return Ok(d);
            }
            if state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(
                    "Tools can change once the thread's current work finishes.".into(),
                ));
            }
            t.tool_overrides = overrides.clone();
            // T3 detaches the provider session ("Tools changed."): the next turn starts fresh.
            d.effects.push(Effect::StopSession {
                thread_id: thread_id.clone(),
            });
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::SetThreadArchived {
            thread_id,
            archived,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if *archived && state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(
                    "stop the running turn before archiving".into(),
                ));
            }
            t.archived = *archived;
            t.updated_at = now;
            if let Some(side) = t.side_chat.as_mut() {
                side.archived_with_parent = false;
            }
            if *archived {
                d.effects.push(Effect::StopSession {
                    thread_id: thread_id.clone(),
                });
            }
            d.events.push(Event::ThreadUpserted { thread: t });
            // Side chats live inside their parent: archiving it archives them, except one
            // still working, and unarchiving restores only those its archive took.
            for id in side_chat::side_chats_of(state, thread_id) {
                let mut c = thread(state, &id)?.clone();
                let takes = if *archived {
                    !c.archived && !working(state, &id)
                } else {
                    c.archived && c.side_chat.as_ref().is_some_and(|s| s.archived_with_parent)
                };
                if !takes {
                    continue;
                }
                c.archived = *archived;
                if let Some(side) = c.side_chat.as_mut() {
                    side.archived_with_parent = *archived;
                }
                if *archived {
                    d.effects.push(Effect::StopSession { thread_id: id });
                }
                d.events.push(Event::ThreadUpserted { thread: c });
            }
        }
        Command::DeleteThread { thread_id } => {
            thread(state, thread_id)?;
            delete_with_cascade(state, thread_id, &mut d);
        }
        Command::DeleteThreadIfUnused { thread_id } => {
            // Checked as the thread is deleted: a message sent since the client looked keeps it.
            if state.threads.contains_key(thread_id) && state.turns_of(thread_id).next().is_none() {
                delete_with_cascade(state, thread_id, &mut d);
            }
        }
        Command::SendMessage { .. } => return send_message(state, command, now, SentAs::Message),
        Command::SwitchProvider {
            thread_id,
            selection,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if (selection.provider, selection.instance.as_deref())
                == (t.provider, t.provider_instance.as_deref())
            {
                // The same provider keeps its session; a model change is a settings change.
                t.model = normalize_model(selection.model.as_deref());
                t.model_options = selection.model_options.clone();
                d.effects.push(Effect::StopSession {
                    thread_id: thread_id.clone(),
                });
            } else {
                switch_provider(state, &mut t, selection, &mut d)?;
            }
            t.updated_at = now;
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::RecoverContext { thread_id, turn_id } => {
            let mut t = thread(state, thread_id)?.clone();
            let turn = turn(state, turn_id)?;
            let (user_item, _) = turn_message(state, turn_id)?;
            let user_item = user_item.id;
            drop_native_session(state, &mut t, &mut d);
            t.recover_context = true;
            t.pending_context = None;
            d.effects.push(Effect::StopSession {
                thread_id: thread_id.clone(),
            });
            let handoff = handoff::prepare(state, &t, &turn.id, &user_item, now, None);
            if handoff.is_some() {
                t.recover_context = false;
            }
            d.events.push(Event::ThreadUpserted { thread: t });
            d.events
                .extend(handoff.map(|item| Event::ItemUpserted { item }));
        }
        Command::NativeForkFailed {
            thread_id,
            turn_id,
            failure,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            let turn = turn(state, turn_id)?;
            let (user_item, _) = turn_message(state, turn_id)?;
            drop_native_session(state, &mut t, &mut d);
            t.pending_context = Some(PendingContext::Fork);
            // The digest went out with the prompt that failed.
            if let Some(side) = t.side_chat.as_mut() {
                side.context_pending = true;
            }
            d.effects.push(Effect::StopSession {
                thread_id: thread_id.clone(),
            });
            let handoff = handoff::prepare(state, &t, &turn.id, &user_item.id, now, None);
            t.pending_context = None;
            d.events.push(Event::ThreadUpserted { thread: t });
            d.events
                .extend(handoff.map(|item| Event::ItemUpserted { item }));
            d.events.push(Event::ItemUpserted {
                item: Item {
                    id: ItemId::new(),
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    kind: ItemKind::Notice {
                        title: handoff::NATIVE_FORK_FAILED_TITLE.into(),
                        message: handoff::native_fork_failed_message(failure),
                    },
                    created_at: now,
                },
            });
        }
        Command::RecordHandoffDelivery { turn_id, delivered } => {
            let turn = turn(state, turn_id)?;
            let session = state
                .threads
                .get(&turn.thread_id)
                .and_then(|t| t.provider_session_id.clone());
            for record in delivered {
                let Some(item) = state.items.get(&record.item_id) else {
                    continue;
                };
                let ItemKind::Handoff { handoff: h } = &item.kind else {
                    continue;
                };
                if h.delivery.is_some() {
                    continue;
                }
                let mut item = item.clone();
                if let ItemKind::Handoff { handoff: h } = &mut item.kind {
                    h.delivery = Some(handoff::HandoffDelivery {
                        native_session: session.clone(),
                        item_ids: record.item_ids.clone(),
                        omitted_item_ids: record.omitted_item_ids.clone(),
                        at: now,
                    });
                }
                d.events.push(Event::ItemUpserted { item });
            }
        }
        Command::ResetProviderSession { thread_id, clear } => {
            let mut t = thread(state, thread_id)?.clone();
            if state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(
                    "stop the running turn before starting a fresh session".into(),
                ));
            }
            if *clear && (t.provider_fork || t.pending_context == Some(PendingContext::Fork)) {
                return Err(CommandError::Conflict(
                    "A fresh session can't start while a fork or merge is still being applied."
                        .into(),
                ));
            }
            if *clear {
                let boundary = state
                    .turns_of(thread_id)
                    .filter(|x| !x.status.is_open())
                    .last()
                    .map(|x| x.id.clone());
                clear_session(state, &mut t, boundary, &mut d);
            } else {
                drop_native_session(state, &mut t, &mut d);
                t.recover_context = state.turns_of(thread_id).any(|x| !x.status.is_open());
            }
            // A fresh session starts without the parent's context.
            if let Some(side) = t.side_chat.as_mut() {
                side.context_pending = false;
            }
            d.events.push(Event::ThreadUpserted { thread: t });
            d.effects.push(Effect::StopSession {
                thread_id: thread_id.clone(),
            });
        }
        Command::RecordContextUsage {
            thread_id,
            used,
            window,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            // A report without a window keeps the one already known.
            let window = window.or_else(|| t.context.as_ref().and_then(|c| c.window));
            let cache_ttl_ms = t.context.as_ref().and_then(|c| c.cache_ttl_ms);
            t.context = Some(ContextUsage {
                used: *used,
                window,
                at: now,
                cache_ttl_ms,
            });
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::RecordCacheTtl { thread_id, ttl_ms } => {
            let mut t = thread(state, thread_id)?.clone();
            if let Some(c) = t.context.as_mut()
                && c.cache_ttl_ms != Some(*ttl_ms)
            {
                c.cache_ttl_ms = Some(*ttl_ms);
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::RecordBackgroundWork { thread_id, work } => {
            let mut t = thread(state, thread_id)?.clone();
            if t.track.background != *work {
                t.track.background = work.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::CompactIdle {
            thread_id,
            turn_id,
            item_id,
            kind,
            measured_at,
        } => {
            if measured_at.is_some_and(|at| !queue::idle_compaction_due(state, thread_id, at, now))
            {
                return Err(CommandError::Conflict(
                    "the thread is not idle as it was".into(),
                ));
            }
            let mut sent = decide(
                state,
                &Command::SendMessage {
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    item_id: item_id.clone(),
                    text: "/compact".into(),
                    scheduled_task_id: None,
                    notification: None,
                    selection: None,
                    output_schema: None,
                },
                now,
            )?;
            for e in &mut sent.events {
                if let Event::TurnUpserted { turn } = e {
                    turn.idle_compaction = Some(*kind);
                }
            }
            return Ok(sent);
        }
        Command::RequeueSteer {
            item_id,
            turn_id,
            notification,
            held,
        } => {
            return queue::requeue_steer(state, item_id, turn_id, notification.clone(), *held, now);
        }
        Command::CancelSteer { item_id } => {
            let item = state
                .items
                .get(item_id)
                .ok_or_else(|| CommandError::NotFound(format!("item {item_id}")))?;
            if let Some(mut turn) = state.turns.get(&item.turn_id).cloned()
                && !turn.cancelled_steers.contains(item_id)
            {
                turn.cancelled_steers.push(item_id.clone());
                d.events.push(Event::TurnUpserted { turn });
            }
        }
        Command::QueueFreshRun {
            thread_id,
            turn_id,
            item_id,
            marker_id,
            text,
            scheduled_task_id,
        } => {
            return queue::queue_fresh_run(
                state,
                thread_id,
                turn_id,
                item_id,
                marker_id,
                text,
                scheduled_task_id,
                now,
            );
        }
        Command::RecordModelChange {
            thread_id,
            from,
            to,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if t.model == *from {
                t.model = normalize_model(Some(to));
                // The turn says what it ran on, not what it was sent with.
                if let Some(mut turn) = state.open_turn(thread_id).cloned()
                    && let Some(selection) = &mut turn.selection
                    && selection.model == *from
                {
                    selection.model = t.model.clone();
                    d.events.push(Event::TurnUpserted { turn });
                }
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::RecordUsageLimit {
            thread_id,
            reset_at,
            label,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            let auto_resume = t.usage_limit.as_ref().is_some_and(|l| l.auto_resume);
            t.usage_limit = Some(UsageLimit {
                reset_at: *reset_at,
                label: label.clone(),
                auto_resume,
            });
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::RecordProviderGoal { thread_id, goal } => {
            let mut t = thread(state, thread_id)?.clone();
            if t.goal != *goal {
                t.goal = goal.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::SetAutoResume { thread_id, on } => {
            let mut t = thread(state, thread_id)?.clone();
            let Some(limit) = t.usage_limit.as_mut() else {
                return Err(CommandError::Conflict(
                    "no usage limit to resume from".into(),
                ));
            };
            limit.auto_resume = *on;
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::SteerMessage {
            thread_id,
            item_id,
            text,
            by_user,
            notification,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if text.trim().is_empty() {
                return Err(CommandError::Invalid("message is empty".into()));
            }
            let running = state
                .turns_of(thread_id)
                .find(|t| t.status == TurnStatus::Running)
                .ok_or_else(|| CommandError::Conflict("no turn is running to steer".into()))?;
            if *by_user {
                close_secret_cards(state, &running.id, &mut d);
            } else {
                let questions = queue::open_questions(state, running);
                if !questions.is_empty() {
                    return Err(CommandError::Invalid(queue::question_blocks_send(
                        thread_id, &questions,
                    )));
                }
            }
            t.updated_at = now;
            d.events.push(Event::ThreadUpserted { thread: t });
            d.events.push(Event::ItemUpserted {
                item: Item {
                    id: item_id.clone(),
                    thread_id: thread_id.clone(),
                    turn_id: running.id.clone(),
                    kind: match notification {
                        Some(notification) => ItemKind::NoticeMessage {
                            text: text.clone(),
                            notification: notification.clone(),
                        },
                        None => ItemKind::UserMessage { text: text.clone() },
                    },
                    created_at: now,
                },
            });
            d.effects.push(Effect::SteerTurn {
                thread_id: thread_id.clone(),
                turn_id: running.id.clone(),
                item_id: item_id.clone(),
                text: text.clone(),
            });
        }
        Command::SteerQueuedTurn { turn_id } => {
            let queued = sent_by_somebody(state, turn_id)?;
            let (item, text) = turn_message(state, turn_id)?;
            let item_id = item.id.clone();
            let running = state
                .turns_of(&queued.thread_id)
                .find(|t| t.status == TurnStatus::Running)
                .ok_or_else(|| CommandError::Conflict("no turn is running to steer".into()))?;
            // A user's message frees an agent that waits on a secret card.
            if queued.scheduled_task_id.is_none() {
                close_secret_cards(state, &running.id, &mut d);
            }
            d.events.push(Event::TurnsRemoved {
                thread_id: queued.thread_id.clone(),
                turn_ids: vec![turn_id.clone()],
            });
            d.events.push(Event::ItemUpserted {
                item: Item {
                    turn_id: running.id.clone(),
                    created_at: now,
                    ..item
                },
            });
            d.effects.push(Effect::SteerTurn {
                thread_id: queued.thread_id.clone(),
                turn_id: running.id.clone(),
                item_id,
                text,
            });
        }
        Command::StartQueuedTurn { turn_id } => {
            let queued = waiting_turn(state, turn_id)?;
            if busy(state, &queued.thread_id, None) {
                return Err(CommandError::Conflict(
                    "the thread is busy; steer the message instead".into(),
                ));
            }
            dispatch(state, queued, now, None, &mut d)?;
        }
        Command::CancelQueuedTurn { turn_id } => {
            let queued = waiting_turn(state, turn_id)?;
            d.events.push(Event::TurnsRemoved {
                thread_id: queued.thread_id.clone(),
                turn_ids: vec![turn_id.clone()],
            });
        }
        Command::EditQueuedTurn { turn_id, text } => {
            let queued = sent_by_somebody(state, turn_id)?;
            if text.trim().is_empty() {
                return Err(CommandError::Invalid("the message is empty".into()));
            }
            let (mut item, _) = turn_message(state, &queued.id)?;
            item.kind = ItemKind::UserMessage { text: text.clone() };
            d.events.push(Event::ItemUpserted { item });
        }
        Command::ReorderQueuedTurn { turn_id, before } => {
            let moved = sent_by_somebody(state, turn_id)?;
            let mut order: Vec<&Turn> = state
                .turns_of(&moved.thread_id)
                .filter(|t| t.status == TurnStatus::Queued && t.waiting)
                .collect();
            order.sort_by_key(|t| (t.queue_order.unwrap_or(i64::MAX), t.id.clone()));
            order.retain(|t| t.id != moved.id);
            let at = match before {
                None => order.len(),
                Some(before) => order.iter().position(|t| &t.id == before).ok_or_else(|| {
                    CommandError::Conflict(format!(
                        "turn {before} is not a queued message of this thread"
                    ))
                })?,
            };
            order.insert(at, moved);
            for (i, t) in order.into_iter().enumerate() {
                let rank = i as i64;
                if t.queue_order != Some(rank) {
                    let mut t = t.clone();
                    t.queue_order = Some(rank);
                    d.events.push(Event::TurnUpserted { turn: t });
                }
            }
        }
        Command::InterruptRun {
            thread_id,
            turn_id,
            reason,
        } => {
            thread(state, thread_id)?;
            let message = match reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                Some(r) => format!("Stopped by an agent: {r}"),
                None => "Stopped by an agent".to_owned(),
            };
            let running = state
                .turns_of(thread_id)
                .filter(|t| t.status.is_open() && !t.waiting)
                .find(|t| turn_id.as_ref().is_none_or(|id| &t.id == id));
            if let Some(turn) = running {
                d.effects.push(Effect::InterruptTurn {
                    thread_id: thread_id.clone(),
                    turn_id: turn.id.clone(),
                });
                finish(state, turn, TurnStatus::Interrupted, now, &mut d);
                interrupt_result(turn, &message, now, &mut d);
                if let Some(next) = next_waiting(state, thread_id) {
                    dispatch(
                        state,
                        next,
                        now,
                        Some((&turn.id, &TurnStatus::Interrupted)),
                        &mut d,
                    )?;
                }
            }
        }
        Command::ResumeQueue { thread_id } => {
            thread(state, thread_id)?;
            let unsent = state
                .unsent_turn(thread_id)
                .filter(|_| !busy(state, thread_id, None))
                .map(|m| Turn {
                    status: TurnStatus::Queued,
                    ended_at: None,
                    checkpoint_root: None,
                    ..m.turn.clone()
                });
            let mut first = None;
            for t in state.turns_of(thread_id).filter(|t| t.waiting && t.held) {
                let mut t = t.clone();
                t.held = false;
                first.get_or_insert_with(|| t.clone());
                d.events.push(Event::TurnUpserted { turn: t });
            }
            if !busy(state, thread_id, None)
                && let Some(t) = unsent
                    .or(first)
                    .or_else(|| next_waiting(state, thread_id).cloned())
            {
                dispatch(state, &t, now, None, &mut d)?;
            }
        }
        Command::ContinueAfterRestart {
            thread_id,
            turn_id,
            item_id,
            note,
        } => {
            let text = if note.is_empty() {
                CONTINUE_PROMPT.to_owned()
            } else {
                format!("{note}\n\n{CONTINUE_PROMPT}")
            };
            let mut d2 = send_message(
                state,
                &Command::SendMessage {
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    item_id: item_id.clone(),
                    text,
                    scheduled_task_id: None,
                    notification: None,
                    selection: None,
                    output_schema: None,
                },
                now,
                // The turn cut short was the latest one.
                SentAs::Report { since: now },
            )?;
            for e in &mut d2.events {
                if let Event::TurnUpserted { turn } = e {
                    turn.continuation = true;
                }
            }
            return Ok(d2);
        }
        Command::RequeueTurn { turn_id } => {
            let turn = turn(state, turn_id)?;
            if turn.status != TurnStatus::Queued {
                return Err(CommandError::Conflict(format!(
                    "turn {turn_id} is not queued"
                )));
            }
            if turn.waiting {
                if !busy(state, &turn.thread_id, None)
                    && next_waiting(state, &turn.thread_id).is_some_and(|t| t.id == turn.id)
                {
                    dispatch(state, turn, now, None, &mut d)?;
                }
                return Ok(d);
            }
            let text = state
                .items
                .values()
                .find_map(|i| match &i.kind {
                    ItemKind::UserMessage { text } if &i.turn_id == turn_id => Some(text.clone()),
                    _ => None,
                })
                .ok_or_else(|| CommandError::Invalid(format!("turn {turn_id} has no message")))?;
            d.effects.push(Effect::StartTurn {
                thread_id: turn.thread_id.clone(),
                turn_id: turn_id.clone(),
                text,
            });
        }
        Command::RecordTurnOutput { turn_id, value } => {
            let mut turn = turn(state, turn_id)?.clone();
            turn.output.value = Some(value.clone());
            turn.output.submitted_at = Some(now);
            d.events.push(Event::TurnUpserted { turn });
        }
        Command::Interrupt { thread_id } => {
            thread(state, thread_id)?;
            stop_turns(state, thread_id, "Stopped by user", now, &mut d);
        }
        Command::Stop { thread_id, reason } => {
            thread(state, thread_id)?;
            let message = match reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                Some(r) => format!("Stopped by an agent: {r}"),
                None => "Stopped by an agent".to_owned(),
            };
            stop_turns(state, thread_id, &message, now, &mut d);
        }
        Command::WithdrawRequest { request_id } => {
            let Some(r) = state
                .requests
                .get(request_id)
                .filter(|r| r.decision.is_none())
            else {
                return Ok(d);
            };
            let mut r = r.clone();
            r.decision = Some(RequestDecision::Deny {
                message: Some("The agent no longer needs an answer.".into()),
            });
            d.events.push(Event::RequestUpserted { request: r });
        }
        Command::RespondRequest {
            request_id,
            decision,
        } => {
            let r = state
                .requests
                .get(request_id)
                .ok_or_else(|| CommandError::NotFound(format!("request {request_id}")))?;
            if r.decision.is_some() {
                return Err(CommandError::Conflict(format!(
                    "request {request_id} is already answered"
                )));
            }
            match (&r.kind, decision) {
                (
                    RequestKind::Questions { .. },
                    RequestDecision::Allow | RequestDecision::AllowSession,
                ) => {
                    return Err(CommandError::Invalid(
                        "this request asks questions; answer them or deny it".into(),
                    ));
                }
                (RequestKind::Questions { questions }, RequestDecision::Answer { answers }) => {
                    if let Some(q) = questions
                        .iter()
                        .find(|q| answers.get(&q.question).is_none_or(|a| a.trim().is_empty()))
                    {
                        return Err(CommandError::Invalid(format!(
                            "no answer for \"{}\"",
                            q.question
                        )));
                    }
                    if let Some((q, least)) = questions.iter().find_map(|q| {
                        let least = q.min_selections.filter(|least| {
                            let answer = format!(", {}, ", answers[&q.question].trim());
                            let picked = q
                                .options
                                .iter()
                                .filter(|o| answer.contains(&format!(", {}, ", o.label)));
                            picked.count() < *least as usize
                        })?;
                        Some((q, least))
                    }) {
                        return Err(CommandError::Invalid(format!(
                            "pick at least {least} of the options for \"{}\"",
                            q.question
                        )));
                    }
                }
                (RequestKind::ToolApproval { .. }, RequestDecision::Answer { .. }) => {
                    return Err(CommandError::Invalid(
                        "this request is a tool approval; allow or deny it".into(),
                    ));
                }
                (
                    RequestKind::ToolApproval {
                        session_grant: false,
                        ..
                    },
                    RequestDecision::AllowSession,
                ) => {
                    return Err(CommandError::Invalid(
                        "this approval cannot be remembered for the session; allow it once".into(),
                    ));
                }
                _ => {}
            }
            let mut r = r.clone();
            r.decision = Some(decision.clone());
            if !r.by_message() {
                d.effects.push(Effect::AnswerRequest {
                    thread_id: r.thread_id.clone(),
                    request_id: r.id.clone(),
                    native_id: r.native_id.clone(),
                    decision: decision.clone(),
                });
            } else if let (
                RequestKind::Questions { questions },
                RequestDecision::Answer { answers },
            ) = (&r.kind, decision)
            {
                let text = questions
                    .iter()
                    .map(|q| format!("{}\n{}", q.question, answers[&q.question].trim()))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let running = state
                    .turns_of(&r.thread_id)
                    .any(|t| t.status == TurnStatus::Running);
                let send = if running {
                    Command::SteerMessage {
                        thread_id: r.thread_id.clone(),
                        item_id: ItemId::new(),
                        text,
                        by_user: true,
                        notification: None,
                    }
                } else {
                    Command::SendMessage {
                        thread_id: r.thread_id.clone(),
                        turn_id: TurnId::new(),
                        item_id: ItemId::new(),
                        text,
                        scheduled_task_id: None,
                        notification: None,
                        selection: None,
                        output_schema: None,
                    }
                };
                let mut sent = match &send {
                    // The answer goes to the session that asked.
                    Command::SendMessage { .. } => {
                        let since = turn(state, &r.turn_id)?.created_at;
                        send_message(state, &send, now, SentAs::Report { since })?
                    }
                    _ => decide(state, &send, now)?,
                };
                // Sending wakes a snoozed thread already.
                sent.events.push(Event::RequestUpserted { request: r });
                return Ok(sent);
            }
            let answered = matches!(decision, RequestDecision::Answer { .. });
            let thread_id = r.thread_id.clone();
            d.events.push(Event::RequestUpserted { request: r });
            // T3: answering the agent's questions wakes a snoozed thread.
            if answered
                && let Some(t) = state.threads.get(&thread_id)
                && t.shelf.snooze.is_some()
            {
                let mut t = t.clone();
                t.shelf = t.shelf.woken();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::RecordProviderSession {
            thread_id,
            session_id,
        } => {
            let mut t = thread(state, thread_id)?.clone();
            if t.provider_session_id.as_deref() != Some(session_id) {
                t.provider_session_id = Some(session_id.clone());
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::MarkTurnStarted { turn_id } => {
            let turn = turn(state, turn_id)?;
            // A turn interrupted before the provider started it stays interrupted.
            if turn.status == TurnStatus::Queued {
                let mut turn = turn.clone();
                turn.status = TurnStatus::Running;
                turn.started_at = Some(now);
                // The session that starts this turn already resumed at the rollback point.
                // A side chat's first prompted message also carried the parent's context.
                let delivered = turn_message(state, turn_id)
                    .map(|(_, text)| side_chat::delivers_context(&text))
                    .unwrap_or(true);
                // Merged-back context went with the prompt unless a slash command held it.
                let merged = turn_message(state, turn_id)
                    .map(|(_, text)| !handoff::is_slash_command(&text))
                    .unwrap_or(true);
                // Neither is for a scheduled run beside the conversation.
                let beside = state
                    .threads
                    .get(&turn.thread_id)
                    .is_some_and(|t| t.conversation_aside().is_some());
                let (delivered, merged) = (delivered && !beside, merged && !beside);
                if let Some(t) = state.threads.get(&turn.thread_id)
                    && (t.provider_resume_at.is_some()
                        || t.provider_fork
                        || (delivered && t.side_chat.as_ref().is_some_and(|s| s.context_pending))
                        || (merged
                            && t.track
                                .merges
                                .iter()
                                .any(|m| m.status == MergeStatus::Pending)))
                {
                    let mut t = t.clone();
                    if merged {
                        let ids: Vec<String> = t
                            .track
                            .merges
                            .iter()
                            .filter(|m| m.status == MergeStatus::Pending)
                            .map(|m| m.id.clone())
                            .collect();
                        merge::consume(&mut t, &ids, now);
                        // T3 shows a merge-back as a context handoff row on the turn it fed.
                        for merge in t.track.merges.iter().filter(|m| ids.contains(&m.id)) {
                            let from = state
                                .threads
                                .get(&merge.source_thread_id)
                                .map_or("another thread", |s| s.title.as_str());
                            d.events.push(Event::ItemUpserted {
                                item: Item {
                                    id: ItemId::new(),
                                    thread_id: turn.thread_id.clone(),
                                    turn_id: turn.id.clone(),
                                    kind: ItemKind::Notice {
                                        title: merge::MERGED_TITLE.into(),
                                        message: format!(
                                            "What happened in \"{from}\" went to the agent with this message."
                                        ),
                                    },
                                    created_at: now,
                                },
                            });
                        }
                    }
                    t.provider_resume_at = None;
                    t.provider_fork = false;
                    if delivered && let Some(side) = t.side_chat.as_mut() {
                        side.context_pending = false;
                    }
                    d.events.push(Event::ThreadUpserted { thread: t });
                }
                d.events.push(Event::TurnUpserted { turn });
            }
        }
        Command::BeginProviderTurn { thread_id, turn_id } => {
            let t = thread(state, thread_id)?;
            if state.turns.contains_key(turn_id) {
                return Err(CommandError::Conflict(format!("turn {turn_id} exists")));
            }
            if busy(state, thread_id, None) {
                return Err(CommandError::Conflict(
                    "the thread is already running a turn".into(),
                ));
            }
            d.events.push(Event::TurnUpserted {
                turn: Turn {
                    id: turn_id.clone(),
                    thread_id: thread_id.clone(),
                    status: TurnStatus::Running,
                    created_at: now,
                    started_at: Some(now),
                    ended_at: None,
                    checkpoint_before: None,
                    checkpoint_after: None,
                    cancelled_steers: Vec::new(),
                    provider_cursor: None,
                    continuation: true,
                    waiting: false,
                    held: false,
                    queue_order: None,
                    idle_compaction: None,
                    scheduled_task_id: None,
                    notification: None,
                    provider: Some(t.provider),
                    provider_instance: t.provider_instance.clone(),
                    selection: None,
                    output: TurnOutput::default(),
                    folder_checkpoints: Default::default(),
                    checkpoint_root: None,
                    own_session: t.set_aside.is_some(),
                },
            });
        }
        Command::RecordItem { item } => {
            thread(state, &item.thread_id)?;
            turn(state, &item.turn_id)?;
            d.events.push(Event::ItemUpserted { item: item.clone() });
        }
        Command::OpenRequest { request } => {
            let turn = turn(state, &request.turn_id)?;
            if !turn.status.is_open() {
                return Err(CommandError::Conflict(format!(
                    "turn {} has ended",
                    turn.id
                )));
            }
            d.events.push(Event::RequestUpserted {
                request: request.clone(),
            });
        }
        Command::FinishTurn { turn_id, status } => {
            let turn = turn(state, turn_id)?;
            if status.is_open() {
                return Err(CommandError::Invalid(
                    "a finished turn needs a terminal status".into(),
                ));
            }
            if turn.status.is_open() {
                finish(state, turn, status.clone(), now, &mut d);
                if *status == TurnStatus::Interrupted {
                    interrupt_result(turn, "Stopped by the provider", now, &mut d);
                }
                if !busy(state, &turn.thread_id, Some(turn_id)) {
                    if matches!(status, TurnStatus::Failed { .. }) {
                        // T3 holds the queue when the run before it failed. A fresh run of the
                        // same schedule goes on: it owes nothing to the conversation that
                        // failed, and holding it would skip every later one.
                        let goes_on = |t: &Turn| {
                            turn.scheduled_task_id.is_some()
                                && t.scheduled_task_id == turn.scheduled_task_id
                                && turn.started_at.is_some()
                                && state
                                    .threads
                                    .get(&turn.thread_id)
                                    .is_none_or(|t| t.usage_limit.is_none())
                                && starts_fresh(state, t)
                        };
                        let mut next: Vec<&Turn> = vec![];
                        for t in state
                            .turns_of(&turn.thread_id)
                            .filter(|t| t.waiting && !t.held)
                        {
                            if goes_on(t) {
                                next.push(t);
                                continue;
                            }
                            let mut t = t.clone();
                            t.held = true;
                            d.events.push(Event::TurnUpserted { turn: t });
                        }
                        next.sort_by_key(|t| (t.queue_order.unwrap_or(i64::MAX), t.id.clone()));
                        if let Some(next) = next.first() {
                            dispatch(state, next, now, Some((turn_id, status)), &mut d)?;
                        }
                    } else if let Some(next) = next_waiting(state, &turn.thread_id) {
                        dispatch(state, next, now, Some((turn_id, status)), &mut d)?;
                    }
                }
            }
        }
        Command::RecordTurnCursor { turn_id, cursor } => {
            let mut turn = turn(state, turn_id)?.clone();
            turn.provider_cursor = Some(cursor.clone());
            d.events.push(Event::TurnUpserted { turn });
        }
        Command::ImportHistory {
            projects,
            threads,
            turns,
            items,
        } => {
            use std::collections::{HashMap, HashSet};
            let mut project_map: HashMap<&ProjectId, ProjectId> = HashMap::new();
            for p in projects {
                if let Some(existing) = state
                    .projects
                    .values()
                    .find(|e| same_path(&e.root, &p.root))
                {
                    project_map.insert(&p.id, existing.id.clone());
                } else if !state.projects.contains_key(&p.id) {
                    project_map.insert(&p.id, p.id.clone());
                    d.events.push(Event::ProjectCreated { project: p.clone() });
                }
            }
            let mut kept: HashSet<&ThreadId> = HashSet::new();
            for t in threads {
                let Some(project_id) = project_map.get(&t.project_id) else {
                    continue;
                };
                let duplicate = state.threads.get(&t.id).or_else(|| {
                    state.threads.values().find(|e| {
                        &e.project_id == project_id
                            && e.title == t.title
                            && e.created_at == t.created_at
                    })
                });
                if let Some(known) = duplicate {
                    // Imports once left out the thread's own folder and its pull requests. The
                    // folder can still be given to a thread that has not gone on in another one.
                    let mut fixed = known.clone();
                    let went_on = state.turns_of(&known.id).any(|e| {
                        !turns
                            .iter()
                            .any(|n| n.thread_id == t.id && n.created_at == e.created_at)
                    });
                    if fixed.worktree.is_none() && !went_on {
                        fixed.worktree.clone_from(&t.worktree);
                    }
                    if fixed.pull_requests.is_empty() {
                        fixed.pull_requests.clone_from(&t.pull_requests);
                    }
                    if fixed != *known {
                        d.events.push(Event::ThreadUpserted { thread: fixed });
                    }
                    continue;
                }
                kept.insert(&t.id);
                let mut t = t.clone();
                t.project_id = project_id.clone();
                d.events.push(Event::ThreadUpserted { thread: t });
            }
            let mut kept_turns: HashSet<&TurnId> = HashSet::new();
            for t in turns.iter().filter(|t| kept.contains(&t.thread_id)) {
                if t.status.is_open() {
                    return Err(CommandError::Invalid(format!(
                        "imported turn {} is still open",
                        t.id
                    )));
                }
                kept_turns.insert(&t.id);
                d.events.push(Event::TurnUpserted { turn: t.clone() });
            }
            for i in items
                .iter()
                .filter(|i| kept_turns.contains(&i.turn_id) && kept.contains(&i.thread_id))
            {
                d.events.push(Event::ItemUpserted { item: i.clone() });
            }
        }
        Command::ReplaceImportedHistory {
            thread_id,
            turns,
            items,
            updated_at,
        } => {
            let t = thread(state, thread_id)?;
            if !crate::merge::is_untouched_import(state, thread_id) {
                return Err(CommandError::Conflict(format!(
                    "Imported thread {thread_id} already contains non-imported activity."
                )));
            }
            if turns
                .iter()
                .any(|t| t.status.is_open() || &t.thread_id != thread_id)
            {
                return Err(CommandError::Invalid(
                    "imported turns must be finished and belong to the thread".into(),
                ));
            }
            d.events.push(Event::TurnsRemoved {
                thread_id: thread_id.clone(),
                turn_ids: state.turns_of(thread_id).map(|t| t.id.clone()).collect(),
            });
            for turn in turns {
                d.events.push(Event::TurnUpserted { turn: turn.clone() });
            }
            for item in items {
                d.events.push(Event::ItemUpserted { item: item.clone() });
            }
            let mut t = t.clone();
            t.updated_at = *updated_at;
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::MergeBack {
            source,
            target,
            point,
        } => {
            let thread = merge::merge_back(
                state,
                source,
                target,
                &point.clone().unwrap_or(merge::SourcePoint::LatestStable),
                now,
            )?;
            d.events.push(Event::ThreadUpserted { thread });
        }
        Command::VisitThread { thread_id } => {
            let t = thread(state, thread_id)?;
            if t.track.visited_at.is_none_or(|v| v < now) {
                let mut t = t.clone();
                t.track.visited_at = Some(now);
                d.events.push(Event::ThreadUpserted { thread: t });
            }
        }
        Command::MarkThreadUnread { thread_id } => {
            let t = merge::mark_unread(state, thread(state, thread_id)?)?;
            d.events.push(Event::ThreadUpserted { thread: t });
        }
        Command::ForkThread {
            source,
            up_to,
            new_thread_id,
            title,
            grouped,
        } => {
            let src = thread(state, source)?;
            let cut = turn(state, up_to)?;
            if &cut.thread_id != source {
                return Err(CommandError::Invalid(format!(
                    "turn {up_to} is not in thread {source}"
                )));
            }
            if cut.status.is_open() {
                return Err(CommandError::Conflict(
                    "wait for that turn to finish before forking".into(),
                ));
            }
            if state.threads.contains_key(new_thread_id) {
                return Err(CommandError::Conflict(format!(
                    "thread {new_thread_id} exists"
                )));
            }
            // T3's `decideForkExecution`: the fork resumes the source's conversation only when the
            // provider that runs it now ran a completed turn, the provider can branch there and
            // the conversation has a session and a cursor for it; otherwise it starts a fresh
            // session handed the copied history ("Fork context").
            let from_run =
                src.set_aside.is_some() && cut.own_session && handoff::in_context(src, &cut.id);
            let talk = scheduled_session::conversation(state, src);
            let source_thread = src;
            let src = if from_run { source_thread } else { &talk };
            let in_context = handoff::in_context(src, &cut.id);
            let native = src.provider.can_rewind()
                && in_context
                && scheduled_session::in_session(src, cut)
                && ran_on_active(cut, src)
                && cut.status == TurnStatus::Completed
                && src.provider_session_id.is_some()
                && cut.provider_cursor.is_some();
            let cursor = cut.provider_cursor.clone().filter(|_| native);
            let copies: Vec<(&Turn, TurnId)> = state
                .turns_of(source)
                .filter(|t| t.id <= *up_to)
                .map(|t| (t, TurnId::new()))
                .collect();
            // A turn from before a `/clear` brings what the thread had then.
            let boundary = if in_context {
                src.context_boundary.clone()
            } else {
                scheduled_session::cleared_before(state, src, &cut.id)
            };
            let boundary = copies
                .iter()
                .rfind(|(old, _)| boundary.as_ref().is_some_and(|b| old.id <= *b))
                .map(|(_, id)| id.clone());
            let title = if title.trim().is_empty() {
                format!("{} (fork)", src.title)
            } else {
                title.trim().to_owned()
            };
            // A fork the user sees as its own thread stays with its source's group.
            let group = (*grouped && src.can_share_group())
                .then(|| thread_group::group_of_or_new(src, &mut d));
            d.events.push(Event::ThreadUpserted {
                thread: Thread {
                    id: new_thread_id.clone(),
                    project_id: src.project_id.clone(),
                    title,
                    provider: src.provider,
                    provider_instance: src.provider_instance.clone(),
                    model: src.model.clone(),
                    model_options: src.model_options.clone(),
                    permission_mode: src.permission_mode,
                    provider_session_id: src.provider_session_id.clone().filter(|_| native),
                    provider_resume_at: cursor,
                    provider_fork: native,
                    parked_sessions: Vec::new(),
                    set_aside: None,
                    context_boundary: boundary,
                    recover_context: false,
                    pending_context: (!native).then_some(PendingContext::Fork),
                    forked_from: Some(source.clone()),
                    track: ThreadTrack {
                        fork_base: copies.last().map(|(_, id)| id.clone()),
                        visited_at: Some(now),
                        ..Default::default()
                    },
                    worktree: src.worktree.clone(),
                    context: None,
                    usage_limit: None,
                    goal: None,
                    shelf: Default::default(),
                    tool_overrides: src.tool_overrides.clone(),
                    delegated_from: None,
                    provider_subagent: None,
                    side_chat: None,
                    workflow: None,
                    pull_requests: Vec::new(),
                    issues: Vec::new(),
                    group,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
            });
            // Copies get fresh ids; time-ordered ids keep the original order. Checkpoint refs
            // belong to the source thread, so copies carry none.
            for (old, turn_id) in copies {
                d.events.push(Event::TurnUpserted {
                    turn: Turn {
                        id: turn_id.clone(),
                        thread_id: new_thread_id.clone(),
                        checkpoint_before: None,
                        checkpoint_after: None,
                        cancelled_steers: Vec::new(),
                        checkpoint_root: None,
                        // A fork of a run's own session goes on in it: that is its conversation.
                        own_session: old.own_session
                            && !(from_run && handoff::in_context(src, &old.id)),
                        ..old.clone()
                    },
                });
                for item in state.items.values().filter(|i| i.turn_id == old.id) {
                    let mut kind = item.kind.clone();
                    // The fork's provider was not handed these: only its own history counts.
                    if let ItemKind::Handoff { handoff } = &mut kind {
                        handoff.superseded = true;
                    }
                    d.events.push(Event::ItemUpserted {
                        item: Item {
                            id: ItemId::new(),
                            thread_id: new_thread_id.clone(),
                            turn_id: turn_id.clone(),
                            kind,
                            ..item.clone()
                        },
                    });
                }
            }
        }
        Command::StartSideChat {
            source,
            new_thread_id,
            title,
            model,
            can_fork,
        } => {
            let src = thread(state, source)?;
            if src.side_chat.is_some() {
                return Err(CommandError::Invalid(
                    "A side chat cannot start another side chat.".into(),
                ));
            }
            if src.delegated_from.is_some() || src.provider_subagent.is_some() {
                return Err(CommandError::Invalid(
                    "A subagent cannot start a side chat.".into(),
                ));
            }
            if state.threads.contains_key(new_thread_id) {
                return Err(CommandError::Conflict(format!(
                    "thread {new_thread_id} exists"
                )));
            }
            // The conversation branches at the parent's latest stable turn when the provider
            // can; otherwise a fresh session is handed the parent's history through that turn
            // (T3's portable fork). Without a stable turn the digest is the whole context.
            // It branches from the conversation, and the digest tells of later scheduled runs.
            let talk = scheduled_session::conversation(state, src);
            let src = &talk;
            let stable = state
                .turns_of(source)
                .filter(|t| t.status == TurnStatus::Completed)
                .filter(|t| scheduled_session::in_session(src, t))
                .last();
            let cursor = stable.and_then(|t| t.provider_cursor.clone());
            let native = *can_fork
                && src.provider_session_id.is_some()
                && cursor.is_some()
                && stable.is_some_and(|t| ran_on_active(t, src));
            let title = match title.trim() {
                "" => side_chat::SIDE_CHAT_TITLE,
                t => t,
            };
            d.events.push(Event::ThreadUpserted {
                thread: Thread {
                    id: new_thread_id.clone(),
                    project_id: src.project_id.clone(),
                    title: title.to_owned(),
                    provider: src.provider,
                    provider_instance: src.provider_instance.clone(),
                    model: match model {
                        Some(m) => normalize_model(Some(m)),
                        None => src.model.clone(),
                    },
                    model_options: src.model_options.clone(),
                    permission_mode: src.permission_mode,
                    provider_session_id: if native {
                        src.provider_session_id.clone()
                    } else {
                        None
                    },
                    provider_resume_at: if native { cursor } else { None },
                    provider_fork: native,
                    parked_sessions: Vec::new(),
                    set_aside: None,
                    context_boundary: None,
                    recover_context: false,
                    pending_context: (!native && stable.is_some()).then_some(PendingContext::Fork),
                    forked_from: None,
                    track: ThreadTrack {
                        visited_at: Some(now),
                        ..Default::default()
                    },
                    worktree: src.worktree.clone(),
                    context: None,
                    usage_limit: None,
                    goal: None,
                    shelf: Default::default(),
                    tool_overrides: src.tool_overrides.clone(),
                    delegated_from: None,
                    provider_subagent: None,
                    workflow: None,
                    side_chat: Some(SideChat {
                        parent_thread_id: source.clone(),
                        root_thread_id: side_chat::root_of(state, source),
                        source_turn_id: stable.map(|t| t.id.clone()),
                        context_pending: true,
                        title_from_first_message: true,
                        archived_with_parent: false,
                    }),
                    pull_requests: Vec::new(),
                    issues: Vec::new(),
                    group: None,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
            });
        }
        Command::RollbackThread { thread_id, turn_id } => {
            let mut t = thread(state, thread_id)?.clone();
            let target = turn(state, turn_id)?;
            if &target.thread_id != thread_id {
                return Err(CommandError::Invalid(format!(
                    "turn {turn_id} is not in thread {thread_id}"
                )));
            }
            if state.open_turn(thread_id).is_some() {
                return Err(CommandError::Conflict(
                    "stop the running turn before rolling back".into(),
                ));
            }
            // Without its first turn a scheduled run's own session is gone, and the thread is
            // back in its conversation, which never saw the run.
            let run_start = scheduled_session::run_start(state, &t);
            let left = run_start.as_ref().is_some_and(|first| turn_id <= first)
                && scheduled_session::leave(state, &mut t);
            let in_talk = |x: &&Turn| {
                scheduled_session::in_session(&t, x)
                    && !(left && run_start.as_ref().is_some_and(|first| x.id >= *first))
            };
            let previous = state
                .turns_of(thread_id)
                .filter(|x| x.id < *turn_id && handoff::in_context(&t, &x.id))
                .filter(in_talk)
                .last();
            // A parked session that ran a removed turn holds it: it cannot be switched back to.
            let removed: Vec<&Turn> = state
                .turns_of(thread_id)
                .filter(|x| x.id >= *turn_id)
                .filter(in_talk)
                .collect();
            t.parked_sessions.retain(|s| {
                !removed
                    .iter()
                    .any(|r| r.provider == Some(s.provider) && r.provider_instance == s.instance)
            });
            let begun_from = begun_from_history(state, &t, &removed);
            match previous {
                // Only scheduled runs of their own go.
                _ if removed.is_empty() => {}
                None => {
                    drop_native_session(state, &mut t, &mut d);
                    // The `/clear` goes with its message: what came before counts again.
                    let kept = state.turns_of(thread_id).filter(|x| x.id < *turn_id).last();
                    let cleared = t.context_boundary.take();
                    t.context_boundary =
                        kept.and_then(|k| scheduled_session::cleared_before(state, &t, &k.id));
                    t.recover_context = cleared.is_some() && kept.is_some();
                    // A side chat still starts from its parent's conversation.
                    if kept.is_none()
                        && let Some(side) = t.side_chat.as_mut()
                        && side.source_turn_id.is_some()
                    {
                        side.context_pending = true;
                        t.pending_context = Some(PendingContext::Fork);
                    }
                }
                // The running provider never got that far: it starts over and is handed the
                // thread, as after a switch.
                Some(p) if !ran_on_active(p, &t) => drop_native_session(state, &mut t, &mut d),
                // A provider that cannot truncate its conversation starts over, and the next
                // prompt replays the kept turns as a handoff (T3's `ensureRollback`).
                Some(_) if !t.provider.can_rewind() => {
                    drop_native_session(state, &mut t, &mut d);
                    t.recover_context = t.pending_context.is_none();
                }
                // Its conversation began in a removed turn, from the history it was handed: the
                // kept turns' cursors belong to another one.
                Some(_) if begun_from.is_some() => {
                    drop_native_session(state, &mut t, &mut d);
                    t.pending_context = match begun_from {
                        Some(handoff::FORK_TITLE) => Some(PendingContext::Fork),
                        Some(handoff::IMPORTED_TITLE) => Some(PendingContext::Imported),
                        _ => t.pending_context,
                    };
                    t.recover_context = t.pending_context.is_none();
                }
                Some(p) => match &p.provider_cursor {
                    Some(c) => t.provider_resume_at = Some(c.clone()),
                    None => {
                        return Err(CommandError::Invalid(
                            "the provider conversation cannot be rewound to that point".into(),
                        ));
                    }
                },
            }
            // It counted the removed turns too.
            if !removed.is_empty() {
                t.context = None;
            }
            t.updated_at = now;
            let turn_ids = state
                .turns_of(thread_id)
                .filter(|x| x.id >= *turn_id)
                .map(|x| x.id.clone())
                .collect();
            d.effects.push(Effect::StopSession {
                thread_id: thread_id.clone(),
            });
            d.events.push(Event::ThreadUpserted { thread: t });
            d.events.push(Event::TurnsRemoved {
                thread_id: thread_id.clone(),
                turn_ids,
            });
        }
        Command::RecordCheckpoint {
            turn_id,
            phase,
            checkpoint,
        } => {
            let mut turn = turn(state, turn_id)?.clone();
            match phase {
                CheckpointPhase::Before => turn.checkpoint_before = Some(checkpoint.clone()),
                CheckpointPhase::After => turn.checkpoint_after = Some(checkpoint.clone()),
            }
            d.events.push(Event::TurnUpserted { turn });
        }
        Command::RecordFolderCheckpoint {
            turn_id,
            phase,
            folder,
            checkpoint,
        } => {
            let mut turn = turn(state, turn_id)?.clone();
            let at = match turn
                .folder_checkpoints
                .iter()
                .position(|c| &c.folder == folder)
            {
                Some(at) => at,
                None => {
                    turn.folder_checkpoints.push(FolderCheckpoint {
                        folder: folder.clone(),
                        before: None,
                        after: None,
                    });
                    turn.folder_checkpoints.len() - 1
                }
            };
            match phase {
                CheckpointPhase::Before => {
                    turn.folder_checkpoints[at].before = Some(checkpoint.clone())
                }
                CheckpointPhase::After => {
                    turn.folder_checkpoints[at].after = Some(checkpoint.clone())
                }
            }
            d.events.push(Event::TurnUpserted { turn });
        }
    }
    Ok(d)
}

/// T3's refusal of a runtime mode change while a turn runs.
pub const MODE_DURING_TURN: &str = "Stop the current turn to change the runtime mode.";

/// What a resumed turn says to the agent (T3's `RestartContinuation` prompt).
pub const CONTINUE_PROMPT: &str = "Continue where you left off. Your last turn was cut short, so a command or other action it started may have finished or may still be running. Before you repeat one that changes state, confirm it did not take effect and is not still running; if you cannot tell, say so instead of repeating it.";

/// At most this many restart continuations in a row within the window, so a turn that keeps
/// crashing Ochre cannot restart it forever.
const MAX_CONTINUATIONS: usize = 3;
const CONTINUATION_WINDOW_MS: Millis = 5 * 60 * 1000;

/// Commands that recover open turns after Ochre restarted (their provider process is gone):
/// queued turns that never started are handed to the provider again; a running turn fails and,
/// when its conversation can be resumed, a continuation turn picks the work back up.
pub fn recovery(state: &State, now: Millis) -> Vec<Command> {
    let mut commands = vec![];
    // Commands that went on after their turn ended with the agent's process.
    for item in state.items.values().filter(|i| i.kind.runs_in_background()) {
        let mut item = item.clone();
        if let ItemKind::ToolCall { output, .. } = &mut item.kind {
            *output = Some("Ended when Ochre stopped.".into());
        }
        commands.push(Command::RecordItem { item });
    }
    for t in state.threads.values() {
        if !t.track.background.is_empty() {
            commands.push(Command::RecordBackgroundWork {
                thread_id: t.id.clone(),
                work: BackgroundWork::default(),
            });
        }
    }
    for t in state.turns.values().filter(|t| t.status.is_open()) {
        if t.status == TurnStatus::Queued {
            commands.push(Command::RequeueTurn {
                turn_id: t.id.clone(),
            });
            continue;
        }
        commands.push(Command::FinishTurn {
            turn_id: t.id.clone(),
            status: TurnStatus::Failed {
                message: "Ochre stopped while this turn was running.".into(),
            },
        });
        let Some(thread) = state.threads.get(&t.thread_id) else {
            continue;
        };
        let chain = state
            .turns_of(&t.thread_id)
            .filter(|x| x.id != t.id)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .take_while(|x| x.continuation && now - x.created_at < CONTINUATION_WINDOW_MS)
            .count()
            + usize::from(t.continuation);
        // T3's `restartContinuationBlocked`: not a settled or snoozed thread.
        let parked = thread.shelf.settled_at.is_some() || thread.shelf.sleeping(now);
        if !thread.archived
            && !parked
            && thread.provider_session_id.is_some()
            && chain < MAX_CONTINUATIONS
        {
            commands.push(Command::ContinueAfterRestart {
                thread_id: t.thread_id.clone(),
                turn_id: TurnId::new(),
                item_id: ItemId::new(),
                note: restart_note(state, &t.id),
            });
        }
    }
    commands
}

/// T3's `RestartBackgroundNote`: the background work a restart cut off in `turn` (background
/// shell commands and subagents still running), so the agent resumes what it still needs.
fn restart_note(state: &State, turn: &TurnId) -> String {
    let mut work: Vec<(&str, String)> = vec![];
    for item in state.items.values().filter(|i| &i.turn_id == turn) {
        let ItemKind::ToolCall {
            name,
            input,
            output,
            ..
        } = &item.kind
        else {
            continue;
        };
        let text = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        match name.as_str() {
            "Bash" if input.get("run_in_background").and_then(|v| v.as_bool()) == Some(true) => {
                let label = text("description")
                    .or_else(|| text("command"))
                    .unwrap_or_else(|| "background command".into());
                work.push(("shell", label));
            }
            "Monitor" if output.is_none() => {
                work.push((
                    "monitor",
                    text("description").unwrap_or_else(|| "background tool".into()),
                ));
            }
            "Agent" | "Task" if output.is_none() => {
                work.push((
                    "subagent",
                    text("description").unwrap_or_else(|| "subagent".into()),
                ));
            }
            _ => {}
        }
    }
    if work.is_empty() {
        return String::new();
    }
    let clip = |s: &str| {
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if s.chars().count() > 160 {
            format!("{}\u{2026}", s.chars().take(159).collect::<String>())
        } else {
            s
        }
    };
    let mut note = "Note: Ochre restarted, and this background work was cancelled before it finished. It will not report back on its own, so resume or restart what you still need and wait for its result:".to_owned();
    for (kind, label) in work.iter().take(10) {
        note.push_str(&format!("\n- {kind}: {}", clip(label)));
    }
    if work.len() > 10 {
        note.push_str(&format!("\n- and {} more", work.len() - 10));
    }
    note
}

/// Ends a turn and settles everything it left open: pending requests are declined and tool
/// calls without output are marked failed.
/// Deletes a thread with its side chats and the subagents working for it, nested ones too
/// (T3's `liveDeletionCascadeIds`).
fn delete_with_cascade(state: &State, thread_id: &ThreadId, d: &mut Decision) {
    let ids =
        std::iter::once(thread_id.clone()).chain(side_chat::deletion_cascade(state, thread_id));
    for id in ids {
        d.effects.push(Effect::StopSession {
            thread_id: id.clone(),
        });
        if let Some(p) = state
            .threads
            .get(&id)
            .and_then(|t| state.projects.get(&t.project_id))
        {
            d.effects.push(Effect::DeleteCheckpoints {
                thread_id: id.clone(),
                root: p.root.clone(),
            });
        }
        delete_left_checkpoints(state, &id, d);
        d.events.push(Event::ThreadDeleted { thread_id: id });
    }
}

/// A moved thread left snapshots in the repositories it worked in before.
fn delete_left_checkpoints(state: &State, thread_id: &ThreadId, d: &mut Decision) {
    let left: std::collections::BTreeSet<&String> = state
        .turns_of(thread_id)
        .filter_map(|t| t.checkpoint_root.as_ref())
        .collect();
    for root in left {
        d.effects.push(Effect::DeleteCheckpoints {
            thread_id: thread_id.clone(),
            root: root.clone(),
        });
    }
}

/// A turn is open, or a delegated task of the thread still runs.
fn working(state: &State, thread_id: &ThreadId) -> bool {
    state.open_turn(thread_id).is_some()
        || state.threads.values().any(|c| {
            c.delegated_from
                .as_ref()
                .is_some_and(|x| &x.parent_thread_id == thread_id)
                && state.open_turn(&c.id).is_some()
        })
}

/// The title of the handoff in `removed` that the running provider's session began from.
fn begun_from_history<'s>(state: &'s State, t: &Thread, removed: &[&Turn]) -> Option<&'s str> {
    state.items_of(&t.id).find_map(|i| match &i.kind {
        ItemKind::Handoff { handoff: h }
            if !h.superseded
                && h.strategy != handoff::HandoffStrategy::DeltaSinceTargetLastSeen
                && h.to.provider == t.provider
                && h.to.instance == t.provider_instance
                && removed.iter().any(|r| r.id == i.turn_id) =>
        {
            Some(h.title.as_str())
        }
        _ => None,
    })
}

/// Another provider compacted the thread after `session` last ran: resuming it would bring back
/// what the compaction dropped (T3's `providerThreadsRetiredByCompaction`).
fn retired_by_compaction(state: &State, t: &Thread, session: &ProviderSession) -> bool {
    let ran_on = |turn: &Turn| {
        turn.provider == Some(session.provider) && turn.provider_instance == session.instance
    };
    // A scheduled run of its own compacts nothing but itself.
    let in_talk = |turn: &Turn| scheduled_session::in_session(t, turn);
    let last = state
        .turns_of(&t.id)
        .filter(|turn| !turn.waiting && ran_on(turn) && in_talk(turn))
        .last()
        .map(|turn| &turn.id);
    state.items_of(&t.id).any(|i| {
        matches!(
            i.kind,
            ItemKind::Compaction {
                running: false,
                failed: None,
                stopped: false,
                ..
            }
        ) && last.is_none_or(|last| i.turn_id > *last)
            && state
                .turns
                .get(&i.turn_id)
                .is_some_and(|x| !ran_on(x) && in_talk(x))
    })
}

/// The turn ran on the provider that runs the thread now (turns before providers were recorded
/// count as having).
fn ran_on_active(turn: &Turn, thread: &Thread) -> bool {
    turn.provider
        .is_none_or(|p| p == thread.provider && turn.provider_instance == thread.provider_instance)
}

/// Forgets the running provider's native session (the next prompt starts a fresh one): the
/// handoffs it was given went with it.
fn drop_native_session(state: &State, t: &mut Thread, d: &mut Decision) {
    t.provider_session_id = None;
    t.provider_resume_at = None;
    t.provider_fork = false;
    t.context = None;
    for mut item in handoff::live_for_active(state, t) {
        if let ItemKind::Handoff { handoff } = &mut item.kind {
            handoff.superseded = true;
        }
        d.events.push(Event::ItemUpserted { item });
    }
}

/// The next prompt starts a conversation of its own: providers are shown only what follows
/// `boundary`. Earlier turns stay in the timeline.
fn clear_session(state: &State, t: &mut Thread, boundary: Option<TurnId>, d: &mut Decision) {
    drop_native_session(state, t, d);
    t.context_boundary = boundary;
    // No session of another provider may be switched back to.
    t.parked_sessions.clear();
    t.set_aside = None;
    t.recover_context = false;
    t.pending_context = None;
    // The goal lived in the session that was dropped.
    t.goal = None;
}

/// The turn starts a session of its own: `/clear`'s message, or a scheduled task's run.
fn starts_fresh(state: &State, turn: &Turn) -> bool {
    state
        .items_of(&turn.thread_id)
        .any(|i| i.turn_id == turn.id && matches!(i.kind, ItemKind::NewSession))
}

/// The handoff item the turn that starts now on `t` needs, with older ones it replaces.
fn handoff_item(
    state: &State,
    t: &mut Thread,
    turn_id: &TurnId,
    user_item: &ItemId,
    now: Millis,
    ended: Option<(&TurnId, &TurnStatus)>,
    d: &mut Decision,
) -> Option<Item> {
    let item = handoff::prepare(state, t, turn_id, user_item, now, ended);
    // Whatever the thread was waiting to hand over goes with this turn's prompt.
    t.recover_context = false;
    t.pending_context = None;
    let item = item?;
    if matches!(&item.kind, ItemKind::Handoff { handoff: h } if h.strategy == handoff::HandoffStrategy::FullThreadSummary)
    {
        // A summary of everything stands in for the ones not delivered yet.
        for mut old in handoff::live_for_active(state, t) {
            if let ItemKind::Handoff { handoff: h } = &mut old.kind
                && h.delivery.is_none()
            {
                h.superseded = true;
                d.events.push(Event::ItemUpserted { item: old });
            }
        }
    }
    Some(item)
}

/// How a message reaches a thread whose latest scheduled run took a session of its own.
#[derive(Clone, Copy)]
pub(crate) enum SentAs<'a> {
    /// Sent to the thread: [`scheduled_session::stays`] tells which session it is for.
    Message,
    /// Comes from work begun `since` then, and goes to the session that began it.
    Report { since: Millis },
    /// A scheduled run that takes a session of its own, shown by the divider `marker`.
    FreshRun { marker: &'a ItemId },
}

/// [`Command::SendMessage`], `cmd` being one.
pub(crate) fn send_message(
    state: &State,
    cmd: &Command,
    now: Millis,
    sent_as: SentAs,
) -> Result<Decision, CommandError> {
    let Command::SendMessage {
        thread_id,
        turn_id,
        item_id,
        text,
        scheduled_task_id,
        notification,
        selection,
        output_schema,
    } = cmd
    else {
        return Err(CommandError::Invalid("not a message".into()));
    };
    let mut d = Decision::default();
    let mut t = thread(state, thread_id)?.clone();
    if t.provider_subagent.is_some() {
        return Err(CommandError::Invalid(
            "A provider's subagent runs on its own and takes no messages.".into(),
        ));
    }
    if text.trim().is_empty() {
        return Err(CommandError::Invalid("message is empty".into()));
    }
    if state.turns.contains_key(turn_id) {
        return Err(CommandError::Conflict(format!("turn {turn_id} exists")));
    }
    // A message that names another provider switches the thread first (T3 does so in
    // dispatch when the run's selection is not the thread's native one).
    if let Some(sel) = selection
        && (sel.provider, sel.instance.as_deref()) != (t.provider, t.provider_instance.as_deref())
    {
        switch_provider(state, &mut t, sel, &mut d)?;
    }
    t.updated_at = now;
    t.archived = false;
    if let Some(side) = t.side_chat.as_mut() {
        side.archived_with_parent = false;
    }
    t.usage_limit = None;
    // A new message brings a settled or snoozed thread back.
    t.shelf.settled_at = None;
    t.shelf.snooze = None;
    // T3: a message clears a hand-made "active" override, so auto-settle applies again.
    t.shelf.unsettled_at = None;
    // Behind a running turn or other queued messages, a message waits its turn; it
    // joins a held queue held.
    let waiting = busy(state, thread_id, None)
        || next_waiting(state, thread_id).is_some()
        || state.turns_of(thread_id).any(|t| t.waiting && t.held);
    let held = state.turns_of(thread_id).any(|t| t.waiting && t.held);
    let mut turn = Turn {
        id: turn_id.clone(),
        thread_id: thread_id.clone(),
        status: TurnStatus::Queued,
        created_at: now,
        started_at: None,
        ended_at: None,
        checkpoint_before: None,
        checkpoint_after: None,
        cancelled_steers: Vec::new(),
        provider_cursor: None,
        continuation: false,
        waiting,
        held: waiting && held,
        queue_order: None,
        idle_compaction: None,
        scheduled_task_id: scheduled_task_id.clone(),
        notification: notification.clone(),
        own_session: false,
        provider: None,
        provider_instance: None,
        selection: Some(ProviderSelection {
            provider: t.provider,
            instance: t.provider_instance.clone(),
            model: t.model.clone(),
            model_options: t.model_options.clone(),
        }),
        output: TurnOutput {
            schema: output_schema.clone(),
            ..Default::default()
        },
        folder_checkpoints: Default::default(),
        checkpoint_root: None,
    };
    if !waiting {
        let stop = Effect::StopSession {
            thread_id: thread_id.clone(),
        };
        let stays = match sent_as {
            SentAs::Message => scheduled_session::stays(state, &t, &turn, text),
            SentAs::Report { since } => t.set_aside.as_deref().is_none_or(|a| since >= a.since),
            SentAs::FreshRun { .. } => {
                let boundary = state
                    .turns_of(thread_id)
                    .filter(|x| !x.status.is_open())
                    .last()
                    .map(|x| x.id.clone());
                let task = scheduled_task_id.as_deref();
                scheduled_session::begin(state, &mut t, turn_id, task, boundary, now);
                d.effects.push(stop.clone());
                true
            }
        };
        if !stays && scheduled_session::go_back(state, &mut t) {
            d.effects.push(stop);
        }
        turn.own_session = t.set_aside.is_some();
        turn.provider = Some(t.provider);
        turn.provider_instance = t.provider_instance.clone();
    }
    let handoff = if waiting || matches!(sent_as, SentAs::FreshRun { .. }) {
        None
    } else {
        handoff_item(state, &mut t, turn_id, item_id, now, None, &mut d)
            .map(|item| Event::ItemUpserted { item })
    };
    d.events.push(Event::ThreadUpserted { thread: t });
    d.events.push(Event::TurnUpserted { turn });
    d.events.extend(handoff);
    d.events.push(Event::ItemUpserted {
        item: Item {
            id: item_id.clone(),
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: ItemKind::UserMessage { text: text.clone() },
            created_at: now,
        },
    });
    if !waiting {
        d.effects.push(Effect::StartTurn {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            text: text.clone(),
        });
    }
    if let SentAs::FreshRun { marker } = sent_as {
        d.events.push(Event::ItemUpserted {
            item: Item {
                id: marker.clone(),
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                kind: ItemKind::NewSession,
                created_at: now,
            },
        });
    }
    Ok(d)
}

/// T3's `provider.switch` on a thread: its running session is set aside (to switch back to)
/// and released, the target's own session, if one is parked, comes forward. The target is
/// handed the conversation by its next prompt.
fn switch_provider(
    state: &State,
    t: &mut Thread,
    to: &ProviderSelection,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let current = (t.provider, t.provider_instance.as_deref());
    let target = (to.provider, to.instance.as_deref());
    if state.open_turn(&t.id).is_some() {
        return Err(CommandError::Conflict(handoff::busy_error(&t.id)));
    }
    if t.provider_subagent.is_some() {
        return Err(CommandError::Invalid(
            "A provider's subagent keeps the provider it started with.".into(),
        ));
    }
    let available = !(to.provider == ProviderKind::Acp && to.instance.is_none());
    match handoff::decide_transition(current, target, false, available) {
        handoff::Transition::Reject => {
            return Err(CommandError::Invalid(
                "The target provider instance is unavailable.".into(),
            ));
        }
        handoff::Transition::Reuse | handoff::Transition::SwitchModelInSession => return Ok(()),
        handoff::Transition::CreateWithHandoff => {}
    }
    scheduled_session::leave(state, t);
    // Turns from before providers were recorded ran on the one that leaves.
    for old in state
        .turns_of(&t.id)
        .filter(|x| x.provider.is_none() && x.status != TurnStatus::Queued)
    {
        let mut old = old.clone();
        old.provider = Some(t.provider);
        old.provider_instance = t.provider_instance.clone();
        d.events.push(Event::TurnUpserted { turn: old });
    }
    let leaving = (t.provider, t.provider_instance.clone());
    // A conversation still waiting to branch from its source is not the new provider's: it
    // starts from the source's history instead ("Fork context").
    if t.provider_fork {
        t.pending_context = Some(PendingContext::Fork);
    }
    if t.provider_session_id.is_some() || t.provider_resume_at.is_some() {
        t.parked_sessions
            .retain(|s| (s.provider, s.instance.clone()) != leaving);
        t.parked_sessions.push(ProviderSession {
            provider: t.provider,
            instance: t.provider_instance.clone(),
            session_id: t.provider_session_id.take(),
            resume_at: t.provider_resume_at.take(),
            fork: std::mem::take(&mut t.provider_fork),
            context: t.context.take(),
        });
    }
    t.provider_resume_at = None;
    t.provider_fork = false;
    t.context = None;
    t.provider_session_id = None;
    if let Some(at) = t
        .parked_sessions
        .iter()
        .position(|s| (s.provider, s.instance.as_deref()) == target)
    {
        let back = t.parked_sessions.remove(at);
        if !retired_by_compaction(state, t, &back) {
            t.provider_session_id = back.session_id;
            t.provider_resume_at = back.resume_at;
            t.provider_fork = back.fork;
            t.context = back.context;
            if back.fork && t.pending_context == Some(PendingContext::Fork) {
                t.pending_context = None;
            }
        }
    }
    t.provider = to.provider;
    t.provider_instance = to.instance.clone();
    t.model = normalize_model(to.model.as_deref());
    t.model_options = to.model_options.clone();
    t.recover_context = false;
    d.effects.push(Effect::StopSession {
        thread_id: t.id.clone(),
    });
    Ok(())
}

/// Closes the secret cards the turn's agent waits on.
fn close_secret_cards(state: &State, turn_id: &TurnId, d: &mut Decision) {
    for item in state.items.values().filter(|i| &i.turn_id == turn_id) {
        if let ItemKind::SecretRequest {
            status: SecretStatus::Pending,
            ..
        } = &item.kind
        {
            let mut item = item.clone();
            if let ItemKind::SecretRequest { status, .. } = &mut item.kind {
                *status = SecretStatus::Cancelled;
            }
            d.events.push(Event::ItemUpserted { item });
        }
    }
}

/// Once a task's result is handed over, only messages still waiting in its queue owe another.
fn keep_waiting_follow_ups(state: &State, t: &mut Thread) {
    t.track
        .task
        .follow_ups
        .retain(|id| state.turns.get(id).is_some_and(|turn| turn.waiting));
}

/// The thread has a turn the provider has or is about to take, `except` aside.
fn busy(state: &State, thread_id: &ThreadId, except: Option<&TurnId>) -> bool {
    state.turns_of(thread_id).any(|t| {
        Some(&t.id) != except
            && (t.status == TurnStatus::Running || (t.status == TurnStatus::Queued && !t.waiting))
    })
}

/// The first queued message that may start (waiting, not held).
fn next_waiting<'s>(state: &'s State, thread_id: &ThreadId) -> Option<&'s Turn> {
    state
        .turns_of(thread_id)
        .filter(|t| t.status == TurnStatus::Queued && t.waiting && !t.held)
        .min_by_key(|t| (t.queue_order.unwrap_or(i64::MAX), t.id.clone()))
}

fn waiting_turn<'s>(state: &'s State, turn_id: &TurnId) -> Result<&'s Turn, CommandError> {
    let t = turn(state, turn_id)?;
    if t.status != TurnStatus::Queued || !t.waiting {
        return Err(CommandError::Conflict(format!(
            "turn {turn_id} is not a queued message"
        )));
    }
    Ok(t)
}

/// [`waiting_turn`], for what may be steered, edited or moved: as in T3, not Ochre's own news.
fn sent_by_somebody<'s>(state: &'s State, turn_id: &TurnId) -> Result<&'s Turn, CommandError> {
    let turn = waiting_turn(state, turn_id)?;
    if turn.notification.is_some() {
        return Err(CommandError::Invalid(
            "Automatic deliveries in the queue cannot be steered, edited or moved.".into(),
        ));
    }
    Ok(turn)
}

/// A turn's user message.
fn turn_message(state: &State, turn_id: &TurnId) -> Result<(Item, String), CommandError> {
    state
        .items
        .values()
        .find_map(|i| match &i.kind {
            ItemKind::UserMessage { text } if &i.turn_id == turn_id => {
                Some((i.clone(), text.clone()))
            }
            _ => None,
        })
        .ok_or_else(|| CommandError::Invalid(format!("turn {turn_id} has no message")))
}

/// Hands a queued message to the provider.
fn dispatch(
    state: &State,
    turn: &Turn,
    now: Millis,
    ended: Option<(&TurnId, &TurnStatus)>,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let (user_item, text) = turn_message(state, &turn.id)?;
    let mut t = turn.clone();
    t.waiting = false;
    t.held = false;
    if let Some(thread) = state.threads.get(&turn.thread_id) {
        t.provider = Some(thread.provider);
        t.provider_instance = thread.provider_instance.clone();
        // What the message goes out with is what the thread runs on now, not what it ran on
        // when the message was queued.
        t.selection = Some(ProviderSelection {
            provider: thread.provider,
            instance: thread.provider_instance.clone(),
            model: thread.model.clone(),
            model_options: thread.model_options.clone(),
        });
        let planned = state
            .items_of(&turn.thread_id)
            .any(|i| i.turn_id == turn.id && matches!(i.kind, ItemKind::Handoff { .. }));
        let mut now_on = thread.clone();
        let fresh = starts_fresh(state, turn);
        let mut stop = false;
        if fresh && (turn.scheduled_task_id.is_some() || !thread.provider_fork) {
            let boundary = state
                .turns_of(&turn.thread_id)
                .filter(|x| {
                    x.id < turn.id
                        && (!x.status.is_open() || ended.is_some_and(|(id, _)| *id == x.id))
                })
                .last()
                .map(|x| x.id.clone());
            stop = true;
            match turn.scheduled_task_id.as_deref() {
                Some(task) => {
                    let task = Some(task);
                    scheduled_session::begin(state, &mut now_on, &turn.id, task, boundary, now);
                }
                None => clear_session(state, &mut now_on, boundary, d),
            }
        } else {
            if !scheduled_session::stays(state, thread, turn, &text) {
                stop = scheduled_session::go_back(state, &mut now_on);
            }
            if !planned {
                let item = handoff_item(state, &mut now_on, &turn.id, &user_item.id, now, ended, d);
                d.events
                    .extend(item.map(|item| Event::ItemUpserted { item }));
            }
        }
        if stop {
            d.effects.push(Effect::StopSession {
                thread_id: turn.thread_id.clone(),
            });
        }
        t.own_session = now_on.set_aside.is_some();
        if now_on != *thread {
            d.events.push(Event::ThreadUpserted { thread: now_on });
        }
    }
    d.events.push(Event::TurnUpserted { turn: t });
    d.effects.push(Effect::StartTurn {
        thread_id: turn.thread_id.clone(),
        turn_id: turn.id.clone(),
        text,
    });
    Ok(())
}

/// T3's `run_interrupt_result`: the turn's record of how it was stopped, which a handoff
/// carries. A turn the provider never started has its own reason.
/// The running turn stops; queued messages stay, held until the user resumes them (T3's Stop
/// holds the queue).
fn stop_turns(state: &State, thread_id: &ThreadId, message: &str, now: Millis, d: &mut Decision) {
    for turn in state.turns_of(thread_id).filter(|t| t.status.is_open()) {
        if !turn.waiting {
            // The active turn, running or handed to the provider: stop it there too.
            d.effects.push(Effect::InterruptTurn {
                thread_id: thread_id.clone(),
                turn_id: turn.id.clone(),
            });
            finish(state, turn, TurnStatus::Interrupted, now, d);
            interrupt_result(turn, message, now, d);
            continue;
        }
        let mut turn = turn.clone();
        turn.waiting = true;
        turn.held = true;
        d.events.push(Event::TurnUpserted { turn });
    }
}

fn interrupt_result(turn: &Turn, reason: &str, now: Millis, d: &mut Decision) {
    let message = if turn.started_at.is_none() {
        "Run interrupted before provider start"
    } else {
        reason
    };
    d.events.push(Event::ItemUpserted {
        item: Item {
            id: ItemId::new(),
            thread_id: turn.thread_id.clone(),
            turn_id: turn.id.clone(),
            kind: ItemKind::Interrupt {
                message: message.into(),
            },
            created_at: now,
        },
    });
}

fn finish(state: &State, turn: &Turn, status: TurnStatus, now: Millis, d: &mut Decision) {
    for r in state
        .requests
        .values()
        .filter(|r| r.turn_id == turn.id && r.decision.is_none())
        // A question the agent did not wait for stays, unless the thread is a task, whose result
        // is what its parent gets (T3).
        .filter(|r| {
            !r.by_message()
                || state
                    .threads
                    .get(&r.thread_id)
                    .is_none_or(|t| t.delegated_from.is_some())
        })
    {
        let mut r = r.clone();
        r.decision = Some(RequestDecision::Deny {
            message: Some("The turn ended.".into()),
        });
        d.events.push(Event::RequestUpserted { request: r });
    }
    // A secret card still open when its run ends closes with it.
    close_secret_cards(state, &turn.id, d);
    for item in state.items.values().filter(|i| i.turn_id == turn.id) {
        if let ItemKind::ToolCall {
            output: None,
            call_id,
            name,
            input,
            ..
        } = &item.kind
        {
            let mut item = item.clone();
            item.kind = ItemKind::ToolCall {
                call_id: call_id.clone(),
                name: name.clone(),
                input: input.clone(),
                output: Some("The turn ended before this tool finished.".into()),
                is_error: true,
            };
            d.events.push(Event::ItemUpserted { item });
        }
        // T3: a provider retry still running when its turn ends failed it, or was stopped.
        if let ItemKind::ProviderRetry {
            attempt,
            max_attempts,
            delay_ms,
            status: RetryStatus::Running,
            message,
        } = &item.kind
        {
            let mut item = item.clone();
            item.kind = ItemKind::ProviderRetry {
                attempt: *attempt,
                max_attempts: *max_attempts,
                delay_ms: *delay_ms,
                status: match &status {
                    TurnStatus::Interrupted => RetryStatus::Stopped,
                    _ => RetryStatus::Failed,
                },
                message: message.clone(),
            };
            d.events.push(Event::ItemUpserted { item });
        }
        // T3: a compaction still running when its turn ends failed, or stopped if interrupted.
        if let ItemKind::Compaction {
            before,
            after,
            running: true,
            ..
        } = &item.kind
        {
            let mut item = item.clone();
            let (failed, stopped) = match &status {
                TurnStatus::Interrupted => (None, true),
                TurnStatus::Failed { message } => (Some(message.clone()), false),
                _ => (Some(String::new()), false),
            };
            item.kind = ItemKind::Compaction {
                before: *before,
                after: *after,
                running: false,
                failed,
                stopped,
            };
            d.events.push(Event::ItemUpserted { item });
        }
    }
    let mut turn = turn.clone();
    turn.status = status;
    turn.ended_at = Some(now);
    d.events.push(Event::TurnUpserted { turn });
}

/// T3's `projectIcon` limits: a kebab-case Lucide name (64), an emoji (32), a monogram of one
/// or two letters or digits, and a known color.
pub(crate) fn check_icon(icon: &ProjectIcon) -> Result<(), CommandError> {
    let color_ok = |c: &str| PROJECT_ICON_COLORS.contains(&c);
    let ok = match icon {
        ProjectIcon::Lucide { name, color } => {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && color_ok(color)
        }
        ProjectIcon::Emoji { emoji } => !emoji.trim().is_empty() && emoji.len() <= 32,
        ProjectIcon::Monogram { text, color } => {
            let n = text.chars().count();
            (1..=2).contains(&n) && text.chars().all(char::is_alphanumeric) && color_ok(color)
        }
    };
    if ok {
        Ok(())
    } else {
        Err(CommandError::Invalid(
            "That project icon is not valid.".into(),
        ))
    }
}

pub(crate) fn project<'a>(state: &'a State, id: &ProjectId) -> Result<&'a Project, CommandError> {
    state
        .projects
        .get(id)
        .ok_or_else(|| CommandError::NotFound(format!("project {id}")))
}

pub(crate) fn thread<'a>(state: &'a State, id: &ThreadId) -> Result<&'a Thread, CommandError> {
    state
        .threads
        .get(id)
        .ok_or_else(|| CommandError::NotFound(format!("thread {id}")))
}

fn turn<'a>(state: &'a State, id: &TurnId) -> Result<&'a Turn, CommandError> {
    state
        .turns
        .get(id)
        .ok_or_else(|| CommandError::NotFound(format!("turn {id}")))
}

/// `"Default"` is a UI sentinel, never a model id.
fn normalize_model(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"))
        .map(str::to_owned)
}

fn default_project_name(root: &str) -> String {
    root.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(root)
        .to_owned()
}

/// Whether two project roots name the same folder. The paths say how to compare them: this also
/// runs in clients on another system than the host. `C:\...` and `\\server\...` ignore case and
/// the kind of slash; in a Unix path both tell folders apart.
pub fn same_path(a: &str, b: &str) -> bool {
    let windows = |s: &str| {
        let bytes = s.as_bytes();
        s.starts_with("\\\\")
            || (bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    };
    if cfg!(windows) || (windows(a) && windows(b)) {
        let norm = |s: &str| s.trim_end_matches(['/', '\\']).replace('\\', "/");
        norm(a).eq_ignore_ascii_case(&norm(b))
    } else {
        a.trim_end_matches('/') == b.trim_end_matches('/')
    }
}
