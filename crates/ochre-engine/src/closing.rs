//! What ends when this owner's process does, so its window can ask before it closes.

use std::collections::{HashMap, HashSet};

use ochre_core::{ThreadId, TurnStatus};
pub use ochre_wire::closing::{Work, WorkKind};

use crate::ochre::Ochre;

/// A thread's part in it.
#[derive(Clone, Debug)]
struct ThreadFacts {
    id: ThreadId,
    title: String,
    /// The thread whose agent runs this one as its subagent.
    parent: Option<ThreadId>,
    /// The workflow run that uses this thread for a step.
    run: Option<String>,
    /// A turn runs, starts or waits for an answer.
    turn: bool,
    /// A message waits for its turn. One held after a Stop waits for the user, not for Ochre:
    /// it is still there after a restart, so it does not count.
    queued: bool,
    background: bool,
}

#[derive(Clone, Debug)]
struct RunFacts {
    id: String,
    title: String,
    /// A step runs now. A run that sleeps or waits for an answer carries on after a restart.
    busy: bool,
}

#[derive(Clone, Debug)]
struct TerminalFacts {
    thread: ThreadId,
    busy: bool,
}

/// A process: its pid, its parent's, and its name.
type Row = (u32, u32, String);

/// Shells, and the console host Windows puts beside them: a shell inside a shell (Git Bash
/// starts itself twice) is as idle as one alone. What runs inside WSL cannot be seen from here.
const IDLE: [&str; 19] = [
    "powershell",
    "pwsh",
    "cmd",
    "bash",
    "sh",
    "zsh",
    "fish",
    "nu",
    "dash",
    "ash",
    "ksh",
    "mksh",
    "tcsh",
    "csh",
    "wsl",
    "wslhost",
    "wslrelay",
    "conhost",
    "openconsole",
];

/// Whether something other than a shell runs below the shell `root`.
fn runs_a_program(root: u32, rows: &[Row]) -> bool {
    let mut children: HashMap<u32, Vec<&Row>> = HashMap::new();
    for row in rows {
        children.entry(row.1).or_default().push(row);
    }
    let mut seen = HashSet::from([root]);
    let mut open = vec![root];
    while let Some(pid) = open.pop() {
        for (child, _, name) in children.get(&pid).into_iter().flatten() {
            if !seen.insert(*child) {
                continue;
            }
            let name = name.to_ascii_lowercase();
            // A zsh prompt theme's helper, which lives as long as its shell.
            let idle = IDLE.contains(&name.strip_suffix(".exe").unwrap_or(&name))
                || name.starts_with("gitstatusd");
            if !idle {
                return true;
            }
            open.push(*child);
        }
    }
    false
}

/// The work, each thread and run once: threads first, then runs, then terminals.
fn collect(threads: &[ThreadFacts], runs: &[RunFacts], terminals: &[TerminalFacts]) -> Vec<Work> {
    let by_id: HashMap<&ThreadId, &ThreadFacts> = threads.iter().map(|t| (&t.id, t)).collect();
    // A subagent stands for the thread the user knows.
    let shown = |thread: &ThreadId| -> Option<&ThreadFacts> {
        let mut at = *by_id.get(thread)?;
        for _ in 0..threads.len() {
            match at.parent.as_ref().and_then(|p| by_id.get(p)) {
                Some(parent) => at = parent,
                None => break,
            }
        }
        Some(at)
    };
    let mut busy_runs: HashSet<&str> = runs
        .iter()
        .filter(|r| r.busy)
        .map(|r| r.id.as_str())
        .collect();
    let mut kinds: Vec<(&ThreadId, WorkKind)> = Vec::new();
    for t in threads {
        let kind = if t.turn {
            WorkKind::Turn
        } else if t.queued {
            WorkKind::Queued
        } else if t.background {
            WorkKind::Background
        } else {
            continue;
        };
        let shown = shown(&t.id).unwrap_or(t);
        if let Some(run) = shown
            .run
            .as_deref()
            .filter(|id| runs.iter().any(|r| r.id == *id))
        {
            busy_runs.insert(run);
            continue;
        }
        // A subagent that works after its parent's turn is the parent's background work.
        let kind = if shown.id == t.id {
            kind
        } else {
            WorkKind::Background
        };
        match kinds.iter_mut().find(|(id, _)| *id == &shown.id) {
            Some((_, known)) => *known = kind.min(*known),
            None => kinds.push((&shown.id, kind)),
        }
    }
    let title = |id: &ThreadId| by_id.get(id).map_or(String::new(), |t| t.title.clone());
    let mut work: Vec<Work> = kinds
        .into_iter()
        .map(|(id, kind)| Work {
            kind,
            name: title(id),
        })
        .collect();
    work.extend(
        runs.iter()
            .filter(|r| busy_runs.contains(r.id.as_str()))
            .map(|r| Work {
                kind: WorkKind::Workflow,
                name: r.title.clone(),
            }),
    );
    work.extend(terminals.iter().filter(|t| t.busy).map(|t| Work {
        kind: WorkKind::Terminal,
        name: title(&t.thread),
    }));
    work
}

/// The processes this owner started, `None` when they cannot be told. As the process monitor,
/// it never opens a process that is not Ochre's own.
fn own_processes() -> Option<Vec<Row>> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    let kind = ProcessRefreshKind::nothing().without_tasks();
    if cfg!(windows) {
        let pids: Vec<Pid> = crate::process::contained_pids()?
            .into_iter()
            .map(Pid::from_u32)
            .collect();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, kind);
    } else {
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    }
    Some(
        system
            .processes()
            .iter()
            .map(|(pid, p)| {
                (
                    pid.as_u32(),
                    p.parent().map_or(0, Pid::as_u32),
                    p.name().to_string_lossy().into_owned(),
                )
            })
            .collect(),
    )
}

impl Ochre {
    /// Whether something here starts by itself later: a thread that goes on when its usage limit
    /// resets or its pull request changes, a scheduled task or a workflow.
    pub fn waits_for_later(&self) -> bool {
        // The timer of a limit that reset longer ago has run.
        let now = crate::provider::now_ms() - 60_000;
        let resumes = self.read(|s| {
            s.threads.values().any(|t| {
                !t.archived
                    && t.shelf.settled_at.is_none()
                    && (t.pull_requests.iter().any(|l| l.watch.is_some())
                        || t.usage_limit.as_ref().is_some_and(|l| {
                            l.auto_resume && l.reset_at.is_some_and(|at| at > now)
                        }))
            })
        });
        resumes
            || self
                .workflows()
                .is_some_and(|e| e.enabled() && e.waits_for_later())
            || self.scheduled_tasks().iter().any(|task| {
                let listens = matches!(task.schedule, crate::scheduled_tasks::Schedule::Webhook(_))
                    && self.task_blocked_by_policy(task).is_none();
                task.enabled && (listens || task.next_run_at.is_some())
            })
    }

    /// What stops when this process ends: turns, messages that wait for one, what agents left
    /// running, workflow steps, and terminals that run something.
    pub fn work_in_progress(&self) -> Vec<Work> {
        let mut threads = self.read(|s| {
            let mut threads: Vec<_> = s.threads.values().collect();
            threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
            threads
                .into_iter()
                .map(|t| ThreadFacts {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    parent: t
                        .provider_subagent
                        .as_ref()
                        .map(|p| p.parent_thread_id.clone()),
                    run: t.workflow.as_ref().map(|w| w.run_id.clone()),
                    turn: s.open_turn(&t.id).is_some(),
                    queued: s
                        .turns_of(&t.id)
                        .any(|t| t.status == TurnStatus::Queued && t.waiting && !t.held),
                    background: false,
                })
                .collect::<Vec<_>>()
        });
        for t in &mut threads {
            t.background = self.works_in_background(&t.id);
        }
        let runs: Vec<RunFacts> = self
            .workflows()
            .filter(|e| e.enabled())
            .map(|e| e.unfinished())
            .unwrap_or_default()
            .into_iter()
            .map(|(run, busy)| RunFacts {
                id: run.id,
                title: run.title,
                busy,
            })
            .collect();
        let shells = self.running_shells();
        let processes = if shells.iter().any(|s| !s.one_command) {
            own_processes()
        } else {
            None
        };
        let terminals: Vec<TerminalFacts> = shells
            .into_iter()
            .map(|shell| TerminalFacts {
                // One that runs a single command ends with it, so it works while it lives.
                busy: shell.one_command
                    || match (shell.pid, &processes) {
                        (Some(pid), Some(rows)) => runs_a_program(pid, rows),
                        // It cannot be told: better one question too many.
                        _ => true,
                    },
                thread: shell.thread,
            })
            .collect();
        collect(&threads, &runs, &terminals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str) -> ThreadFacts {
        ThreadFacts {
            id: ThreadId::from(id),
            title: format!("Title {id}"),
            parent: None,
            run: None,
            turn: false,
            queued: false,
            background: false,
        }
    }

    fn run(id: &str, busy: bool) -> RunFacts {
        RunFacts {
            id: id.into(),
            title: format!("Run {id}"),
            busy,
        }
    }

    fn found(work: &[Work]) -> Vec<(WorkKind, &str)> {
        work.iter().map(|w| (w.kind, w.name.as_str())).collect()
    }

    #[test]
    fn idle_threads_sleeping_runs_and_idle_shells_are_no_work() {
        let shell = TerminalFacts {
            thread: ThreadId::from("a"),
            busy: false,
        };
        assert!(collect(&[thread("a")], &[run("r", false)], &[shell]).is_empty());
    }

    #[test]
    fn every_kind_of_work_is_named_once() {
        let a = ThreadFacts {
            turn: true,
            queued: true,
            background: true,
            ..thread("a")
        };
        let b = ThreadFacts {
            queued: true,
            ..thread("b")
        };
        let c = ThreadFacts {
            background: true,
            ..thread("c")
        };
        let busy = |id: &str| TerminalFacts {
            thread: ThreadId::from(id),
            busy: true,
        };
        let work = collect(
            &[a, b, c, thread("d")],
            &[run("r", true)],
            &[busy("d"), busy("gone")],
        );
        assert_eq!(
            found(&work),
            [
                (WorkKind::Turn, "Title a"),
                (WorkKind::Queued, "Title b"),
                (WorkKind::Background, "Title c"),
                (WorkKind::Workflow, "Run r"),
                (WorkKind::Terminal, "Title d"),
                (WorkKind::Terminal, ""),
            ]
        );
    }

    #[test]
    fn a_subagent_counts_for_the_thread_that_started_it() {
        let child = |id: &str, parent: &str| ThreadFacts {
            parent: Some(ThreadId::from(parent)),
            turn: true,
            ..thread(id)
        };
        let threads = [
            child("grandchild", "child"),
            child("child", "a"),
            thread("a"),
        ];
        assert_eq!(
            found(&collect(&threads, &[], &[])),
            [(WorkKind::Background, "Title a")]
        );
        let mut working = threads.to_vec();
        working[2].turn = true;
        assert_eq!(
            found(&collect(&working, &[], &[])),
            [(WorkKind::Turn, "Title a")]
        );
        // One whose parent is gone, and a loop, still count.
        let lost = [child("x", "gone"), child("y", "z"), child("z", "y")];
        assert!(!collect(&lost, &[], &[]).is_empty());
    }

    #[test]
    fn a_workflows_agent_step_counts_for_its_run() {
        let step = ThreadFacts {
            run: Some("r".into()),
            turn: true,
            ..thread("step")
        };
        assert_eq!(
            found(&collect(&[step], &[run("r", false)], &[])),
            [(WorkKind::Workflow, "Run r")]
        );
    }

    #[test]
    fn a_shell_works_while_a_program_runs_below_it() {
        let row = |pid, parent, name: &str| (pid, parent, name.to_owned());
        let idle = [
            row(10, 1, "pwsh.exe"),
            row(11, 10, "conhost.exe"),
            row(12, 10, "bash.exe"),
            row(13, 12, "Bash.exe"),
            row(20, 1, "node.exe"),
        ];
        assert!(!runs_a_program(10, &idle), "shells only");
        let mut busy = idle.to_vec();
        busy.push(row(14, 13, "cargo.exe"));
        assert!(runs_a_program(10, &busy), "a program two shells down");
        assert!(!runs_a_program(99, &busy), "a shell that is gone");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_shell_is_idle_until_it_runs_something() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut shell = Command::new("sh")
            .stdin(Stdio::piped())
            .spawn()
            .expect("sh");
        let works = || runs_a_program(shell.id(), &own_processes().expect("listed"));
        assert!(!works());
        let mut input = shell.stdin.as_ref().expect("stdin");
        input.write_all(b"sleep 60\n").expect("write");
        let found = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            works()
        });
        crate::process::kill_tree(shell.id());
        let _ = shell.wait();
        assert!(found, "sleep runs below the shell");
    }

    #[cfg(windows)]
    #[test]
    fn a_real_shell_is_idle_until_it_runs_something() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        crate::process::contain_child_processes();
        let mut shell = Command::new("cmd.exe")
            .args(["/d", "/q", "/k"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("cmd");
        let works = || runs_a_program(shell.id(), &own_processes().expect("the job lists them"));
        assert!(!works());
        let mut input = shell.stdin.as_ref().expect("stdin");
        input
            .write_all(b"%SystemRoot%\\System32\\ping.exe -n 60 127.0.0.1\r\n")
            .expect("write");
        let found = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            works()
        });
        let rows = own_processes().unwrap_or_default();
        for (pid, _, _) in rows.iter().filter(|(_, parent, _)| *parent == shell.id()) {
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
        }
        let _ = shell.kill();
        let _ = shell.wait();
        assert!(found, "ping runs below the shell");
    }
}
