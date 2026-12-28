//! T3's "Triage an issue" in the interface (`useStartTriage`, `TriageDraftHero`): the palette
//! action prepares a session and opens a "No project" draft with the playbook linked; the draft's
//! hero explains the rest. The engine side is `ochre_engine::triage`.

use ochre_i18n::{jsx, t};
use rune::{El, Tx, col, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};

/// What the hero and the failure toast tell a user to type in a terminal.
pub(crate) const CLI_COMMAND: &str = "ochre triage";

/// The playbook link's label in the prompt; its presence marks a triage draft.
const PLAYBOOK_LINK: &str = "[triage-playbook.md](";

/// T3's `isTriagePrompt`: the draft still holds the playbook link.
pub(crate) fn is_triage_prompt(prompt: &str) -> bool {
    prompt.contains(PLAYBOOK_LINK)
}

/// How long the hero shows "Copied".
const COPIED_SECS: f64 = 1.5;

/// A toast says "Starting triage…" when the draft has not opened after this long.
const SLOW_SECS: f64 = 0.4;

/// The view a triage was asked from, to tell whether the user went elsewhere while it ran.
type View = (Option<ochre_core::ThreadId>, Option<ochre_core::ProjectId>);

#[derive(Default)]
pub(crate) struct Triage {
    running: Option<Running>,
    copied: bool,
}

struct Running {
    from: View,
    loading_toast: Option<u64>,
}

impl AppState {
    fn current_view(&self) -> View {
        (self.selected.clone(), self.draft_project.clone())
    }

    /// An error toast that is never auto-dismissed and offers the CLI command.
    fn triage_failed(&mut self, description: String) {
        let description = if description.is_empty() {
            t!("An error occurred.")
        } else {
            description
        };
        self.toast_edit(|toast| {
            toast.title = t!("Could not start triage");
            toast.description = Some(t!(
                "{description} Run {command} in a terminal instead.",
                description = description.as_str(),
                command = CLI_COMMAND
            ));
            toast.error = true;
            toast.copy = Some((t!("Copy command"), CLI_COMMAND.to_owned()));
        });
    }

    /// T3's `useStartTriage`: writes the session files, then opens a "No project" draft with the
    /// playbook linked in the composer.
    pub(crate) fn start_triage(&mut self) {
        if !self.scratch.available {
            self.triage_failed(t!("This machine cannot start threads without a project."));
            return;
        }
        if self.triage.running.is_some() {
            return;
        }
        self.triage.running = Some(Running {
            from: self.current_view(),
            loading_toast: None,
        });
        self.spawn_message(async move {
            crate::sleep::sleep(std::time::Duration::from_secs_f64(SLOW_SECS)).await;
            Incoming::TriageSlow
        });
        let client = self.client.clone();
        self.spawn_message(async move {
            let who = ochre_wire::triage::TriageClient {
                label: Some("Ochre desktop".to_owned()),
                app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                os: Some(std::env::consts::OS.to_owned()),
            };
            let result = async {
                let prepared = client
                    .call::<ochre_wire::method::TriagePrepare>(who)
                    .await
                    .map_err(|e| e.message())?;
                let project = client
                    .call::<ochre_wire::method::ScratchEnsure>(ochre_wire::Empty {})
                    .await
                    .map(|created| created.project_id)
                    .map_err(|e| crate::client_calls::engine_text(&e))?;
                Ok((project, prepared.prompt))
            }
            .await;
            Incoming::TriagePrepared(result)
        });
    }

    /// The fast path did not finish: say so, once.
    pub(crate) fn triage_slow(&mut self) {
        if self
            .triage
            .running
            .as_ref()
            .is_none_or(|r| r.loading_toast.is_some())
        {
            return;
        }
        let id = self.toast_edit(|toast| {
            toast.title = t!("Starting triage…");
            toast.loading = true;
        });
        if let Some(running) = self.triage.running.as_mut() {
            running.loading_toast = Some(id);
        }
    }

    pub(crate) fn triage_prepared(
        &mut self,
        result: Result<(ochre_core::ProjectId, String), String>,
        tx: &mut Tx,
    ) {
        let Some(running) = self.triage.running.take() else {
            return;
        };
        if let Some(id) = running.loading_toast {
            self.close_toast(id);
        }
        match result {
            Err(error) => self.triage_failed(if error.is_empty() {
                t!("Ochre could not open a new thread.")
            } else {
                error
            }),
            // The user went elsewhere while they waited; the draft stays closed.
            Ok(_) if self.current_view() != running.from => {}
            Ok((project_id, prompt)) => {
                self.scratch.available = true;
                self.projects = self.read_projects();
                self.lists_changed();
                self.scratch.id = Some(project_id.clone());
                self.new_thread(project_id);
                crate::commands::restore(&mut self.cs_mut().edit, &prompt);
                self.composer_changed();
                tx.focus(self.ckey("composer"), false);
            }
        }
    }

    /// The hero's "or run ochre triage": copies the command and says so for a moment.
    pub(crate) fn copy_triage_command(&mut self, tx: &mut Tx) {
        tx.copy(CLI_COMMAND);
        self.triage.copied = true;
        self.spawn_message(async {
            crate::sleep::sleep(std::time::Duration::from_secs_f64(COPIED_SECS)).await;
            Incoming::TriageCopiedDone
        });
    }

    pub(crate) fn triage_copied_done(&mut self) {
        self.triage.copied = false;
    }

    /// The open draft is a triage session: in "No project", with the playbook still linked.
    pub(crate) fn in_triage_draft(&self) -> bool {
        self.thread.is_none()
            && self.in_scratch()
            && is_triage_prompt(&crate::commands::serialize(&self.cs().edit))
    }
}

/// T3's `TriageDraftHero`, in place of "What should we work on?".
pub(crate) fn draft_hero(state: &AppState, kit: &Kit) -> El {
    let heading = text(jsx!("What went wrong?"))
        .font(crate::scratch_ui::heading(400.0))
        .color(kit.c.text_base);
    let machine = row()
        .key("triage-machine")
        .gap(6.0)
        .center_y()
        .help(t!(
            "The agent reads Ochre's logs and source here, and asks before it applies a fix or posts anything."
        ))
        .child(
            text(t!("This machine"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(format!("v{}", ochre_wire::triage::VERSION))
                .font(kit.ty.ui)
                .color(kit.c.text_muted),
        );
    let copy = row()
        .key("triage-copy-command")
        .role("button")
        .label(t!("Copy command"))
        .help(jsx!("Copy command, for a terminal"))
        .focusable(true)
        .gap(4.0)
        .center_y()
        .px(4.0)
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.copy_triage_command(tx))
        .children(if state.triage.copied {
            vec![text(jsx!("Copied")).font(kit.ty.ui).color(kit.c.text_muted)]
        } else {
            vec![
                text(jsx!("or run")).font(kit.ty.ui).color(kit.c.text_muted),
                text(CLI_COMMAND).font(kit.ty.mono).color(kit.c.text_muted),
            ]
        });
    col()
        .w_full()
        .grow(1.0)
        .center()
        .padding(28.0)
        .gap(8.0)
        .child(heading)
        .child(
            row()
                .h(24.0)
                .gap(6.0)
                .center_y()
                .child(machine)
                .child(text("·").font(kit.ty.ui).color(kit.c.text_muted))
                .child(copy),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_playbook_link_marks_a_triage_prompt() {
        let prompt =
            "Read [triage-playbook.md](C:%5CUsers%5Ct%5Ctriage-playbook.md) and follow it. ";
        assert!(is_triage_prompt(prompt));
        assert!(is_triage_prompt(&format!("{prompt}The build crashes")));
        assert!(!is_triage_prompt("Read the playbook"));
        assert!(!is_triage_prompt("[main.rs](./src/main.rs)"));
    }
}
