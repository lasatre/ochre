//! T3's `proactivePanelsEnabled` (`useProactivePanels`): the right panel opens on its own when
//! there is something new to look at. A pull request linked to the open thread comes first;
//! otherwise Changes opens for a finished turn that edited at least 3 files or 50 lines. A
//! panel the user opened or closed since wins: the tick only reacts to a thread's change.

use ochre_core::{ThreadId, TurnId, TurnStatus};
use rune::Tx;

use crate::app::AppState;
use crate::diff_sources::{DiffLoad, DiffSource};

/// T3's thresholds for a turn worth showing.
const MIN_FILES: usize = 3;
const MIN_LINES: u64 = 50;

#[derive(Default)]
pub(crate) struct Proactive {
    /// The thread the observation belongs to, whether it was running, how many pull requests
    /// it had linked, and the turn whose diff is waited for.
    thread: Option<ThreadId>,
    running: bool,
    links: usize,
    /// How many subagents were working.
    agents: usize,
    waiting: Option<TurnId>,
}

impl AppState {
    /// Subagents of the open thread that are working now.
    fn working_subagents(&self) -> usize {
        let Some(view) = &self.thread else {
            return 0;
        };
        crate::relationships_ui::relations(
            &view.summary.thread,
            self.threads.iter().chain(&self.archived),
        )
        .active
        .len()
    }

    pub(crate) fn proactive_tick(&mut self, tx: &mut Tx) -> bool {
        if !self.settings.diffs.proactive_panels {
            self.extra.proactive = Proactive::default();
            return false;
        }
        let Some(view) = self.thread.as_ref() else {
            self.extra.proactive = Proactive::default();
            return false;
        };
        let id = view.summary.thread.id.clone();
        let running = view.turns.last().is_some_and(|t| t.status.is_open());
        let links = view.summary.thread.pull_requests.len();
        let latest = view
            .turns
            .last()
            .filter(|t| t.status == TurnStatus::Completed)
            .map(|t| t.id.clone());
        let link = view.summary.thread.pull_requests.last().cloned();
        let agents = self.working_subagents();
        let previous = std::mem::take(&mut self.extra.proactive);
        let same = previous.thread.as_ref() == Some(&id);
        let mut next = Proactive {
            thread: Some(id),
            running,
            links,
            agents,
            waiting: same.then_some(previous.waiting.clone()).flatten(),
        };
        let mut changed = false;
        if same {
            // A subagent that starts opens the Subagents tab; once it is closed it stays closed
            // until another starts.
            if agents > previous.agents {
                self.show_tab(crate::files::Tab::Subagents);
                changed = true;
            }
            // A pull request linked to the thread opens first.
            if links > previous.links
                && let Some(link) = link
            {
                let project = self
                    .thread
                    .as_ref()
                    .map(|t| t.summary.thread.project_id.to_string())
                    .unwrap_or_default();
                self.open_pull_request_target(&ochre_wire::pr_page::LinkTarget {
                    project_id: project,
                    host: link.host,
                    repository: link.repository,
                    number: link.number,
                    reveal: None,
                    tab: ochre_wire::pr_page::LinkTab::Summary,
                });
                next.waiting = None;
                changed = true;
            } else if previous.running && !running && next.waiting.is_none() {
                next.waiting = latest.clone();
            }
        }
        if let Some(turn) = next.waiting.clone()
            && self.diff_panel.is_none()
        {
            match self.turn_diff(&turn).map(|c| &c.load) {
                Some(DiffLoad::Loaded(files)) => {
                    let lines: u64 = files.iter().map(|f| f.additions + f.deletions).sum();
                    if files.len() >= MIN_FILES || lines >= MIN_LINES {
                        self.open_diff(Some(DiffSource::Turn(turn)), None, tx);
                        changed = true;
                    }
                    next.waiting = None;
                }
                Some(DiffLoad::Failed(_)) => next.waiting = None,
                _ => {}
            }
        } else if self.diff_panel.is_some() {
            next.waiting = None;
        }
        self.extra.proactive = next;
        changed
    }
}
