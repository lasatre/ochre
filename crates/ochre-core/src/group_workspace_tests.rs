#![expect(clippy::unwrap_used, reason = "tests")]

use crate::workspace::{missing_workspace_message, missing_workspace_path};
use crate::*;

struct World {
    s: State,
    now: Millis,
}

impl World {
    fn new() -> Self {
        Self {
            s: State::default(),
            now: 1_000,
        }
    }
    fn try_run(&mut self, c: Command) -> Result<Decision, CommandError> {
        self.now += 1;
        let d = decide(&self.s, &c, self.now)?;
        d.events.iter().for_each(|e| self.s.apply(e));
        Ok(d)
    }
    fn run(&mut self, c: Command) -> Decision {
        self.try_run(c).unwrap()
    }
    fn project(&mut self, root: &str) -> ProjectId {
        let project_id = ProjectId::new();
        self.run(Command::CreateProject {
            project_id: project_id.clone(),
            name: String::new(),
            root: root.into(),
        });
        project_id
    }
    fn thread(&mut self, project: &ProjectId, title: &str) -> ThreadId {
        let thread_id = ThreadId::new();
        self.run(Command::CreateThread {
            thread_id: thread_id.clone(),
            project_id: project.clone(),
            title: title.into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        });
        thread_id
    }
    fn send(&mut self, t: &ThreadId) -> TurnId {
        let turn_id = TurnId::new();
        self.run(Command::SendMessage {
            thread_id: t.clone(),
            turn_id: turn_id.clone(),
            item_id: ItemId::new(),
            text: "do it".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        });
        turn_id
    }
    fn finish(&mut self, turn_id: &TurnId, status: TurnStatus) {
        self.run(Command::FinishTurn {
            turn_id: turn_id.clone(),
            status,
        });
    }
    fn done(&mut self, t: &ThreadId) -> TurnId {
        let turn = self.send(t);
        self.run(Command::MarkTurnStarted {
            turn_id: turn.clone(),
        });
        self.finish(&turn, TurnStatus::Completed);
        turn
    }
    fn set(
        &mut self,
        t: &ThreadId,
        group: Option<ThreadGroup>,
        expected: Option<Option<ThreadGroup>>,
    ) -> Result<Decision, CommandError> {
        self.try_run(Command::SetThreadGroup {
            thread_id: t.clone(),
            group,
            expected,
        })
    }
    fn shelf(&mut self, t: &ThreadId, f: impl Fn(&Shelf, Millis) -> Shelf) {
        let shelf = f(&self.s.threads[t].shelf, self.now);
        self.run(Command::SetThreadShelf {
            thread_id: t.clone(),
            shelf,
        });
    }
    fn group(&self, t: &ThreadId) -> Option<&ThreadGroup> {
        self.s.threads[t].group.as_ref()
    }
    fn move_to(&mut self, t: &ThreadId, project: &ProjectId) -> Result<Decision, CommandError> {
        let thread = self.s.threads[t].clone();
        self.try_run(Command::MoveThreadWorkspace {
            thread_id: t.clone(),
            project_id: project.clone(),
            worktree: None,
            expected_project_id: thread.project_id,
            expected_worktree: thread.worktree.map(|w| w.path),
        })
    }
}

fn group(id: &str, name: &str) -> ThreadGroup {
    ThreadGroup {
        id: id.into(),
        name: name.into(),
        icon: None,
    }
}

fn message(e: CommandError) -> String {
    match e {
        CommandError::NotFound(m) | CommandError::Invalid(m) | CommandError::Conflict(m) => m,
    }
}

#[test]
fn a_group_spans_projects_and_refuses_a_stale_or_invalid_change() {
    let mut w = World::new();
    let (p, q) = (w.project("C:/a"), w.project("C:/b"));
    let (a, b) = (w.thread(&p, "a"), w.thread(&q, "b"));
    let g = group("g-1", " Billing ");
    let d = w.set(&a, Some(g.clone()), Some(None)).unwrap();
    assert_eq!(
        d.events.len(),
        1,
        "one thread changes, nothing else is sent"
    );
    assert_eq!(w.group(&a).unwrap().name, "Billing");
    w.set(&b, w.group(&a).cloned(), None).unwrap();
    assert_eq!(w.group(&a), w.group(&b));
    assert!(
        w.set(&b, w.group(&a).cloned(), None)
            .unwrap()
            .events
            .is_empty()
    );

    // The caller saw it in no group, but it has one now.
    let e = w.set(&b, None, Some(None)).unwrap_err();
    assert_eq!(
        message(e),
        "The thread group changed. Review its membership and try again."
    );
    // An older client drops the icon, so only id and name are compared.
    let mut with_icon = group("g-1", "Billing");
    with_icon.icon = Some(ProjectIcon::Lucide {
        name: "credit-card".into(),
        color: "green".into(),
    });
    w.set(&b, Some(with_icon.clone()), None).unwrap();
    w.set(&b, None, Some(Some(group("g-1", "Billing"))))
        .unwrap();
    assert_eq!(w.group(&b), None);

    for bad in [
        group("", "x"),
        group("a b", "x"),
        group(&"a".repeat(65), "x"),
        group("g", "  "),
        group("g", "a\nb"),
        group("g", &"x".repeat(81)),
        ThreadGroup {
            icon: Some(ProjectIcon::Monogram {
                text: "ABC".into(),
                color: "red".into(),
            }),
            ..group("g", "x")
        },
        ThreadGroup {
            icon: Some(ProjectIcon::Lucide {
                name: "rocket".into(),
                color: "mauve".into(),
            }),
            ..group("g", "x")
        },
    ] {
        assert!(matches!(
            w.set(&a, Some(bad), None),
            Err(CommandError::Invalid(_))
        ));
    }
}

#[test]
fn editing_a_group_reaches_every_member_and_ungroups_them() {
    let mut w = World::new();
    let p = w.project("C:/a");
    let (a, b, c) = (w.thread(&p, "a"), w.thread(&p, "b"), w.thread(&p, "c"));
    for t in [&a, &b] {
        w.set(t, Some(group("g", "One")), None).unwrap();
    }
    w.run(Command::SetThreadArchived {
        thread_id: b.clone(),
        archived: true,
    });
    let edit = |group: Option<ThreadGroup>| Command::EditThreadGroup {
        group_id: "g".into(),
        group,
    };
    assert_eq!(w.run(edit(Some(group("g", "Two")))).events.len(), 2);
    assert_eq!(w.group(&b).unwrap().name, "Two");
    assert!(w.try_run(edit(Some(group("h", "Two")))).is_err());
    w.run(edit(None));
    assert_eq!((w.group(&a), w.group(&b), w.group(&c)), (None, None, None));
    assert!(matches!(
        w.try_run(edit(None)),
        Err(CommandError::NotFound(_))
    ));
}

#[test]
fn a_started_thread_and_a_fork_join_the_group_of_their_source() {
    let mut w = World::new();
    let p = w.project("C:/a");
    let (parent, one, two) = (
        w.thread(&p, "Ship\tthe  thing"),
        w.thread(&p, "1"),
        w.thread(&p, "2"),
    );
    let join = |child: &ThreadId| Command::JoinSpawnedThread {
        parent: parent.clone(),
        child: child.clone(),
    };
    w.run(join(&one));
    w.run(join(&two));
    let g = w.group(&parent).unwrap().clone();
    assert_eq!(g.name, "Ship the thing");
    assert_eq!((w.group(&one), w.group(&two)), (Some(&g), Some(&g)));
    // Taken out by the user, it stays out of that group; the next thread gets a new one.
    w.set(&parent, None, None).unwrap();
    let three = w.thread(&p, "3");
    w.run(join(&three));
    assert_ne!(w.group(&three).unwrap().id, g.id);
    assert_eq!(w.group(&three), w.group(&parent));

    let up_to = w.done(&one);
    let fork = |w: &mut World, source: &ThreadId, up_to: &TurnId, grouped| {
        let new_thread_id = ThreadId::new();
        w.run(Command::ForkThread {
            source: source.clone(),
            up_to: up_to.clone(),
            new_thread_id: new_thread_id.clone(),
            title: String::new(),
            grouped,
        });
        new_thread_id
    };
    let forked = fork(&mut w, &one, &up_to, true);
    assert_eq!(w.group(&forked), Some(&g));
    let off = fork(&mut w, &one, &up_to, false);
    assert_eq!(w.group(&off), None);
    // An ungrouped source joins a new group with its first fork.
    let loose = w.thread(&p, "Loose");
    let up_to = w.done(&loose);
    let forked = fork(&mut w, &loose, &up_to, true);
    assert_eq!(w.group(&forked).unwrap().name, "Loose");
    assert_eq!(w.group(&forked), w.group(&loose));
}

#[test]
fn tasks_and_side_chats_share_no_group() {
    let mut w = World::new();
    let p = w.project("C:/a");
    let parent = w.thread(&p, "parent");
    let side = ThreadId::new();
    w.run(Command::StartSideChat {
        source: parent.clone(),
        new_thread_id: side.clone(),
        title: String::new(),
        model: None,
        can_fork: false,
    });
    let task = w.thread(&p, "task");
    w.run(Command::SetDelegation {
        thread_id: task.clone(),
        delegation: Delegation {
            parent_thread_id: parent.clone(),
            wake: true,
            delivered: false,
        },
    });
    let other = w.thread(&p, "other");
    for (a, b) in [
        (&parent, &side),
        (&parent, &task),
        (&side, &other),
        (&task, &other),
    ] {
        let d = w.run(Command::JoinSpawnedThread {
            parent: a.clone(),
            child: b.clone(),
        });
        assert!(d.events.is_empty());
    }
}

#[test]
fn a_thread_added_to_a_sleeping_group_sleeps_until_the_latest_wake() {
    let mut w = World::new();
    let p = w.project("C:/a");
    let ids: Vec<ThreadId> = (0..6).map(|n| w.thread(&p, &n.to_string())).collect();
    let g = group("g", "G");
    for t in &ids[..3] {
        w.set(t, Some(g.clone()), None).unwrap();
    }
    w.shelf(&ids[0], |s, now| s.snoozed(Some(50_000), now));
    w.shelf(&ids[1], |s, now| s.snoozed(Some(90_000), now));
    // One member is awake.
    w.set(&ids[3], Some(g.clone()), None).unwrap();
    assert_eq!(w.s.threads[&ids[3]].shelf.snooze, None);
    w.shelf(&ids[3], |s, now| s.settled(now));
    w.shelf(&ids[2], |s, now| s.settled(now));
    w.set(&ids[4], Some(g.clone()), None).unwrap();
    assert_eq!(
        w.s.threads[&ids[4]].shelf.snooze.as_ref().unwrap().until,
        Some(90_000)
    );
    // One that waits on the user, or failed, stays awake.
    let turn = w.send(&ids[5]);
    w.finish(
        &turn,
        TurnStatus::Failed {
            message: "x".into(),
        },
    );
    w.set(&ids[5], Some(g.clone()), None).unwrap();
    assert_eq!(w.s.threads[&ids[5]].shelf.snooze, None);
}

#[test]
fn a_thread_moves_only_when_idle_and_where_the_caller_saw_it() {
    let mut w = World::new();
    let (p, q) = (w.project("C:/a"), w.project("C:/b"));
    let t = w.thread(&p, "t");
    let turn = w.send(&t);
    assert_eq!(
        message(w.move_to(&t, &q).unwrap_err()),
        "Finish or stop the thread's current work before moving it."
    );
    w.run(Command::MarkTurnStarted {
        turn_id: turn.clone(),
    });
    let snap = |name: &str| CheckpointRef {
        ref_name: name.into(),
        commit: name.into(),
        tree: name.into(),
    };
    let record = |phase, name: &str| Command::RecordCheckpoint {
        turn_id: turn.clone(),
        phase,
        checkpoint: snap(name),
    };
    w.run(record(CheckpointPhase::Before, "b"));
    w.finish(&turn, TurnStatus::Completed);
    let e = w
        .try_run(Command::MoveThreadWorkspace {
            thread_id: t.clone(),
            project_id: q.clone(),
            worktree: None,
            expected_project_id: q.clone(),
            expected_worktree: None,
        })
        .unwrap_err();
    assert_eq!(message(e), "The thread's workspace changed. Try again.");
    let d = w.move_to(&t, &q).unwrap();
    assert!(matches!(&d.effects[..], [Effect::StopSession { .. }]));
    assert_eq!(w.s.thread_cwd(&t).as_deref(), Some("C:/b"));
    // The snapshot taken as it moved still belongs to the folder it left.
    w.run(record(CheckpointPhase::After, "a"));
    let moved = &w.s.turns[&turn];
    assert_eq!(moved.checkpoint_root.as_deref(), Some("C:/a"));
    assert!(moved.has_checkpoints());
    let d = w.run(Command::DeleteThread {
        thread_id: t.clone(),
    });
    let roots: Vec<&str> = d
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::DeleteCheckpoints { root, .. } => Some(root.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(roots, ["C:/b", "C:/a"]);

    let t = w.thread(&p, "t");
    w.run(Command::UpdateProject {
        project_id: q.clone(),
        patch: ProjectPatch {
            archived: Some(true),
            ..Default::default()
        },
    });
    assert_eq!(
        message(w.move_to(&t, &q).unwrap_err()),
        "The destination project is unavailable."
    );
    w.run(Command::SetThreadArchived {
        thread_id: t.clone(),
        archived: true,
    });
    assert!(message(w.move_to(&t, &q).unwrap_err()).starts_with("Only active threads"));
}

#[test]
fn a_side_chat_stays_in_its_project() {
    let mut w = World::new();
    let (p, q) = (w.project("C:/a"), w.project("C:/b"));
    let t = w.thread(&p, "t");
    let side = ThreadId::new();
    w.run(Command::StartSideChat {
        source: t,
        new_thread_id: side.clone(),
        title: String::new(),
        model: None,
        can_fork: false,
    });
    assert_eq!(
        message(w.move_to(&side, &q).unwrap_err()),
        "Side chats cannot change projects."
    );
}

#[test]
fn a_missing_folder_pauses_the_thread_until_resume_sends_the_message_again() {
    let mut w = World::new();
    let p = w.project("C:/gone");
    let t = w.thread(&p, "t");
    let turn = w.send(&t);
    let queued = w.send(&t);
    w.finish(
        &turn,
        TurnStatus::Failed {
            message: missing_workspace_message("C:/gone"),
        },
    );
    assert_eq!(w.s.missing_workspace(&t).unwrap().path, "C:/gone");
    assert!(w.s.turns[&queued].held, "the queue waits");

    let repair = |thread: &ThreadId, expected: &str| Command::RepairProjectRoot {
        project_id: p.clone(),
        thread_id: thread.clone(),
        root: "C:/found".into(),
        expected_root: expected.into(),
    };
    assert_eq!(
        message(w.try_run(repair(&t, "C:/other")).unwrap_err()),
        "Finish or stop the thread's current work before moving it.",
        "a queued message is work"
    );
    w.run(Command::CancelQueuedTurn {
        turn_id: queued.clone(),
    });
    let neighbour = w.thread(&p, "Neighbour");
    let busy = w.send(&neighbour);
    assert_eq!(
        message(w.try_run(repair(&t, "C:/gone")).unwrap_err()),
        "\"Neighbour\" is still working in this project. Finish or stop it first."
    );
    w.finish(&busy, TurnStatus::Completed);
    assert!(message(w.try_run(repair(&t, "C:/other")).unwrap_err()).contains("is available"));
    let d = w.run(repair(&t, "C:/gone"));
    assert_eq!(d.events.len(), 1, "the threads themselves do not change");
    assert_eq!(d.effects.len(), 2, "both sessions stop");
    assert!(w.s.missing_workspace(&t).is_none());
    assert!(w.s.unsent_turn(&t).is_some());

    let later = w.send(&neighbour);
    w.finish(&later, TurnStatus::Interrupted);
    let d = w.run(Command::ResumeQueue {
        thread_id: t.clone(),
    });
    assert!(
        matches!(&d.effects[..], [Effect::StartTurn { turn_id, text, .. }] if *turn_id == turn && text == "do it")
    );
    assert_eq!(w.s.turns[&turn].status, TurnStatus::Queued);
    assert!(w.s.unsent_turn(&t).is_none());
}

#[test]
fn the_missing_folder_is_read_from_t3s_messages_old_and_new() {
    let now = missing_workspace_message("C:/x");
    assert_eq!(missing_workspace_path(&now), Some("C:/x"));
    let old = format!("{now}. Restore the folder at this path before retrying.");
    assert_eq!(missing_workspace_path(&old), Some("C:/x"));
    assert_eq!(missing_workspace_path("spawn failed"), None);
}

#[test]
fn expecting_no_group_survives_the_wire() {
    let command = |expected| Command::SetThreadGroup {
        thread_id: ThreadId::from("t"),
        group: None,
        expected,
    };
    for expected in [None, Some(None), Some(Some(group("g", "G")))] {
        let c = command(expected);
        let text = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Command>(&text).unwrap(), c, "{text}");
    }
}

#[test]
fn group_names_are_one_line_within_the_limit() {
    assert_eq!(group_name("  a\tb "), Some("a b".into()));
    assert_eq!(group_name(" \n "), None);
    assert_eq!(
        group_name(&"\u{1F680}".repeat(50)).unwrap().chars().count(),
        40
    );
    assert_eq!(ThreadGroup::new("\n").name, "Thread group");
}
