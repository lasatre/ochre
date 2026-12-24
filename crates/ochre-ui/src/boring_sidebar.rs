//! T3's boring sidebar (Settings → Labs → Beta): active threads grouped into project folders
//! (`Sidebar.tsx`, `Sidebar.logic.ts` `groupSidebarThreadsByProject` and
//! `resolveSidebarFolderDot`, `sidebar/SidebarProjectFolderHeader.tsx`). This file holds the
//! decisions; `sidebar.rs` draws the rows.

use ochre_core::ProjectId;
use ochre_wire::ThreadSummary;

/// T3's `FOLDER_PREVIEW_COUNT`: threads an open folder lists before "Show more".
pub(crate) const PREVIEW_COUNT: usize = 6;

/// T3's `groupSidebarThreadsByProject`: folders follow `projects` order and threads keep their
/// input order. A project with no threads gets a folder only when `keep_empty` says so, and a
/// thread whose project is not listed has no folder.
pub(crate) fn group_by_project<T>(
    projects: &[ProjectId],
    threads: Vec<T>,
    project_of: impl Fn(&T) -> &ProjectId,
    keep_empty: impl Fn(&ProjectId) -> bool,
) -> Vec<(ProjectId, Vec<T>)> {
    let mut folders: Vec<(ProjectId, Vec<T>)> =
        projects.iter().map(|p| (p.clone(), Vec::new())).collect();
    for thread in threads {
        if let Some(folder) = folders.iter_mut().find(|(id, _)| id == project_of(&thread)) {
            folder.1.push(thread);
        }
    }
    folders.retain(|(id, threads)| !threads.is_empty() || keep_empty(id));
    folders
}

/// T3's `sortWorkingThreadsBySend`: newest message the user sent first (a thread that has had
/// none counts from its creation), then by id.
pub(crate) fn sort_by_send(threads: &mut [ThreadSummary]) {
    let sent = |s: &ThreadSummary| {
        s.thread
            .created_at
            .max(s.latest_user_message_at.unwrap_or(0))
    };
    threads.sort_by(|a, b| {
        sent(b)
            .cmp(&sent(a))
            .then_with(|| a.thread.id.cmp(&b.thread.id))
    });
}

/// What a folder lists of its threads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Listing<T> {
    /// The rows drawn under the header.
    pub(crate) shown: Vec<T>,
    /// The threads the folder does not list; "Show more" and the header's count and dot speak
    /// for them.
    pub(crate) hidden: Vec<T>,
    /// Offers "Show less".
    pub(crate) can_show_less: bool,
}

/// T3's `projectFolders` listing: an open folder lists the first six threads and a closed one
/// none, either way keeping the open thread listed; "Show more" lists them all.
pub(crate) fn list_folder<T: Clone>(
    threads: &[T],
    collapsed: bool,
    show_all: bool,
    is_open: impl Fn(&T) -> bool,
) -> Listing<T> {
    let show_all = !collapsed && show_all;
    let preview = if collapsed { 0 } else { PREVIEW_COUNT };
    let tail = threads.get(preview..).unwrap_or_default();
    let hidden: Vec<T> = tail.iter().filter(|t| !is_open(t)).cloned().collect();
    if show_all || hidden.is_empty() {
        return Listing {
            shown: threads.to_vec(),
            hidden: Vec::new(),
            can_show_less: show_all && !hidden.is_empty(),
        };
    }
    let mut shown: Vec<T> = threads.iter().take(preview).cloned().collect();
    shown.extend(tail.iter().find(|t| is_open(t)).cloned());
    Listing {
        shown,
        hidden,
        can_show_less: false,
    }
}

/// How a thread row's status reads to the folder dot (T3's `resolveSidebarRowStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowStatus {
    Input,
    Approval,
    Request,
    Limited,
    Failed,
    /// Finished; `unseen` when the user has not opened it since.
    Ready {
        unseen: bool,
    },
    Working,
    /// Nothing to say.
    Quiet,
}

/// T3's dot on a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dot {
    Attention,
    Failed,
    Unread,
    Working,
}

/// T3's `resolveSidebarFolderDot`: the most urgent state among the folder's hidden threads.
pub(crate) fn folder_dot(statuses: &[RowStatus]) -> Option<Dot> {
    let has = |wanted: fn(&RowStatus) -> bool| statuses.iter().any(wanted);
    if has(|s| {
        matches!(
            s,
            RowStatus::Input | RowStatus::Approval | RowStatus::Request | RowStatus::Limited
        )
    }) {
        return Some(Dot::Attention);
    }
    if has(|s| *s == RowStatus::Failed) {
        return Some(Dot::Failed);
    }
    if has(|s| *s == RowStatus::Working) {
        return Some(Dot::Working);
    }
    // Rows show Done only for ready threads, so the dot follows the same rule.
    has(|s| *s == RowStatus::Ready { unseen: true }).then_some(Dot::Unread)
}

/// What the folder dot reads for a thread. A thread whose latest turn finished since the user
/// last opened it (the row's "Done") is unread; one whose latest turn failed since then is
/// failed; one that `waits` for its subagents still works.
pub(crate) fn row_status(summary: &ThreadSummary, rolled_need: bool, waits: bool) -> RowStatus {
    use ochre_core::ThreadActivity;
    if rolled_need {
        return RowStatus::Request;
    }
    match summary.activity {
        ThreadActivity::WaitingOnRequest if summary.pending_questions > 0 => RowStatus::Input,
        ThreadActivity::WaitingOnRequest => RowStatus::Approval,
        _ if summary.thread.usage_limit.is_some() => RowStatus::Limited,
        ThreadActivity::Running => RowStatus::Working,
        ThreadActivity::Idle if summary.failed && !summary.plan_ready => RowStatus::Failed,
        ThreadActivity::Idle if waits => RowStatus::Working,
        ThreadActivity::Idle if summary.unread && !summary.plan_ready => {
            RowStatus::Ready { unseen: true }
        }
        ThreadActivity::Idle => RowStatus::Quiet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> ProjectId {
        ProjectId::from(s)
    }

    #[test]
    fn each_thread_lands_in_its_projects_folder_and_empty_projects_drop_unless_kept() {
        let projects = [id("t3code"), id("fleet"), id("notes")];
        let threads = vec![
            ("a", id("t3code")),
            ("orphan", id("deleted")),
            ("b", id("t3code")),
        ];
        let summarize = |keep: &dyn Fn(&ProjectId) -> bool| {
            group_by_project(&projects, threads.clone(), |t| &t.1, keep)
                .into_iter()
                .map(|(project, threads)| {
                    (
                        project.to_string(),
                        threads.into_iter().map(|t| t.0).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let name = |p: &str, t: &[&'static str]| (p.to_owned(), t.to_vec());
        assert_eq!(
            summarize(&|_| true),
            [
                name("t3code", &["a", "b"]),
                name("fleet", &[]),
                name("notes", &[])
            ]
        );
        assert_eq!(summarize(&|_| false), [name("t3code", &["a", "b"])]);
        // A pinned project keeps its empty folder while other empty projects drop out.
        assert_eq!(
            summarize(&|p| p == &id("fleet")),
            [name("t3code", &["a", "b"]), name("fleet", &[])]
        );
    }

    fn numbers(count: usize) -> Vec<usize> {
        (0..count).collect()
    }

    #[test]
    fn an_open_folder_lists_six_and_offers_the_rest() {
        let list = list_folder(&numbers(9), false, false, |_| false);
        assert_eq!(list.shown, numbers(6));
        assert_eq!(list.hidden, [6, 7, 8]);
        assert!(!list.can_show_less);

        let all = list_folder(&numbers(9), false, true, |_| false);
        assert_eq!(all.shown, numbers(9));
        assert!(all.hidden.is_empty());
        assert!(all.can_show_less);

        // Six or fewer have nothing to show more of.
        let few = list_folder(&numbers(6), false, false, |_| false);
        assert_eq!(few.shown, numbers(6));
        assert!(few.hidden.is_empty() && !few.can_show_less);
    }

    #[test]
    fn a_closed_folder_lists_nothing_but_the_open_thread() {
        let closed = list_folder(&numbers(4), true, false, |t| *t == 2);
        assert_eq!(closed.shown, [2]);
        assert_eq!(closed.hidden, [0, 1, 3]);

        // Only the open thread in the folder: nothing hidden, so it is simply listed.
        let only = list_folder(&[7], true, false, |t| *t == 7);
        assert_eq!(only.shown, [7]);
        assert!(only.hidden.is_empty());

        // "Show more" does not open a closed folder.
        let still = list_folder(&numbers(4), true, true, |_| false);
        assert!(still.shown.is_empty());
        assert_eq!(still.hidden.len(), 4);
    }

    #[test]
    fn the_open_thread_stays_listed_past_the_preview() {
        let list = list_folder(&numbers(9), false, false, |t| *t == 8);
        assert_eq!(list.shown, [0, 1, 2, 3, 4, 5, 8]);
        assert_eq!(list.hidden, [6, 7]);
        // The open thread is no hidden one: with only it past the preview there is no more.
        let none = list_folder(&numbers(7), false, false, |t| *t == 6);
        assert_eq!(none.shown, numbers(7));
        assert!(none.hidden.is_empty());
    }

    #[test]
    fn the_dot_flags_the_most_urgent_hidden_thread_and_stays_quiet_otherwise() {
        use RowStatus::*;
        assert_eq!(folder_dot(&[Quiet]), None);
        assert_eq!(folder_dot(&[]), None);
        assert_eq!(folder_dot(&[Quiet, Working]), Some(Dot::Working));
        assert_eq!(
            folder_dot(&[Working, Ready { unseen: true }]),
            Some(Dot::Working)
        );
        assert_eq!(folder_dot(&[Ready { unseen: false }]), None);
        assert_eq!(
            folder_dot(&[Ready { unseen: true }, Limited]),
            Some(Dot::Attention)
        );
        assert_eq!(folder_dot(&[Failed, Working]), Some(Dot::Failed));
        assert_eq!(folder_dot(&[Failed, Input]), Some(Dot::Attention));
        assert_eq!(folder_dot(&[Request]), Some(Dot::Attention));
        assert_eq!(folder_dot(&[Approval]), Some(Dot::Attention));
    }

    #[test]
    fn a_completed_unvisited_thread_reads_as_unread_unless_a_plan_waits() {
        use ochre_core::ThreadActivity;
        let mut summary = ThreadSummary {
            thread: crate::side_chat_ui::tests::fixture("t"),
            activity: ThreadActivity::Idle,
            pending_requests: 0,
            pending_questions: 0,
            plan_ready: false,
            woke_at: None,
            unread: false,
            failed: false,
            latest_user_message_at: None,
            notice: Default::default(),
            timing: None,
            last_failed: false,
            has_completed_turn: false,
            has_user_message: false,
            child_status: None,
            fork_turn: None,
            diff_turn: None,
            last_reply: None,
            workspace_missing: None,
        };
        assert_eq!(row_status(&summary, false, false), RowStatus::Quiet);
        summary.unread = true;
        assert_eq!(
            folder_dot(&[row_status(&summary, false, false)]),
            Some(Dot::Unread)
        );
        summary.plan_ready = true;
        assert_eq!(row_status(&summary, false, false), RowStatus::Quiet);
        summary.plan_ready = false;
        summary.activity = ThreadActivity::Running;
        assert_eq!(row_status(&summary, false, false), RowStatus::Working);
        // A failure since the last visit outranks the unread dot.
        summary.activity = ThreadActivity::Idle;
        summary.failed = true;
        assert_eq!(row_status(&summary, false, false), RowStatus::Failed);
        assert_eq!(
            folder_dot(&[row_status(&summary, false, false)]),
            Some(Dot::Failed)
        );
    }
}
