//! T3's Workflows page (`components/workflows/*`): the runs that wait on you, the runs under way
//! and all of them, one run's feed with its steps and questions, and the definitions editor.
//! Opened from the palette ("Open workflows"); agent threads open from their step.

use ochre_i18n::{jsx, t};
use ochre_wire::workflows::{
    DefinitionFile, DeleteDefinition, Question, Run, RunView, SaveDefinition, Signal, StepView,
    ViewParams, Withdraw, WorkflowsView,
};
use ochre_wire::{IdParams, method};
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl, TextArea, TextInput};
use serde_json::{Value, json};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Filter {
    #[default]
    NeedsYou,
    Running,
    All,
}

/// The definitions editor: the files, and the one being written.
pub(crate) struct Definitions {
    files: Vec<DefinitionFile>,
    current: Option<String>,
    text: TextEdit,
    name: TextEdit,
    creating: bool,
    dirty: bool,
    /// `(ok, message)` after a save or delete.
    message: Option<(bool, String)>,
}

#[derive(Default)]
pub(crate) struct WorkflowsPage {
    pub(crate) open: bool,
    filter: Filter,
    show_skipped: bool,
    /// The host has a workflow database (it opened).
    available: bool,
    enabled: bool,
    runs: Vec<Run>,
    questions: Vec<Question>,
    selected: Option<String>,
    view: Option<Box<RunView>>,
    /// The choice that waits for a reason, and the reason being written.
    choice: Option<(String, String)>,
    reason: TextEdit,
    error: Option<String>,
    defs: Option<Box<Definitions>>,
    /// Titles of the runs that thread chips name, and the runs already asked for.
    chip_titles: std::collections::BTreeMap<String, String>,
    chip_asked: std::collections::BTreeSet<String>,
}

const STARTER: &str = "const { workflow, step, ask, stop, title } = T3;\n\nworkflow(\n  \"my-workflow\",\n  { version: 1, payload: Schema.Struct({ name: Schema.String }) },\n  Effect.fn(function* (payload) {\n    yield* title(`Hello ${payload.name}`);\n    const answer = yield* ask(\"ok\", { title: `Run for ${payload.name}?`, choices: [\"Yes\", \"No\"] });\n    if (Option.isNone(answer) || answer.value.choice === \"No\") return yield* stop(\"declined\");\n    return yield* step(\"done\", { returns: Schema.String }, Effect.succeed(`Hello ${payload.name}`));\n  }),\n);\n";

impl WorkflowsPage {
    fn needs_you(&self, run: &Run) -> bool {
        run.status == "paused" || self.questions.iter().any(|q| q.run_id == run.id)
    }

    fn shown(&self) -> Vec<&Run> {
        self.runs
            .iter()
            .filter(|r| match self.filter {
                Filter::NeedsYou => !r.is_ended() && self.needs_you(r),
                Filter::Running => !r.is_ended() && !self.needs_you(r),
                Filter::All => true,
            })
            .collect()
    }
}

impl AppState {
    /// The page opens at once with the runs it last read: they are kept up to date while
    /// workflows are on (at start-up and on the host's updates), so it shows no empty frame.
    pub(crate) fn open_workflows(&mut self) {
        self.settings_open = false;
        self.usage_page.open = false;
        self.close_pr_page();
        self.close_issues_page();
        self.workflows.open = true;
    }

    pub(crate) fn open_workflow_run(&mut self, run: &str) {
        self.open_workflows();
        self.workflows.filter = Filter::All;
        self.workflow_select(Some(run.to_owned()));
    }

    pub(crate) fn close_workflows(&mut self) {
        self.workflows.open = false;
    }

    /// Reads the engine again: the runs, the questions and the run on show.
    pub(crate) fn workflows_refresh(&mut self) {
        if !self.workflows.open && !self.settings.workflows_enabled {
            return;
        }
        let params = ViewParams {
            show_skipped: self.workflows.show_skipped,
            selected: self.workflows.selected.clone(),
        };
        let selected = params.selected.clone();
        let with_files = self.workflows.defs.is_some();
        let client = self.client.clone();
        self.ask_then(
            async move {
                let view = client
                    .call::<method::WorkflowsViewMethod>(params)
                    .await
                    .ok()?;
                let files = if with_files && view.available {
                    client
                        .call::<method::WorkflowDefinitions>(Default::default())
                        .await
                        .ok()
                } else {
                    None
                };
                Some((view, files))
            },
            move |state, answer| {
                let Some((view, files)) = answer else {
                    return;
                };
                // A newer pick has its own read on the way.
                if state.workflows.selected != selected {
                    return;
                }
                let WorkflowsView {
                    available,
                    enabled,
                    runs,
                    questions,
                    view,
                } = view;
                let p = &mut *state.workflows;
                p.available = available;
                if !available {
                    return;
                }
                p.enabled = enabled;
                p.runs = runs;
                p.questions = questions;
                p.view = view.map(Box::new);
                if let (Some(d), Some(files)) = (p.defs.as_mut(), files) {
                    d.files = files;
                }
            },
        );
    }

    /// A run or the definitions stand over the list in a compact window.
    pub(crate) fn workflow_detail_open(&self) -> bool {
        self.workflows.selected.is_some() || self.workflows.defs.is_some()
    }

    pub(crate) fn workflow_leave_detail(&mut self) {
        if self.workflows.defs.take().is_none() {
            self.workflow_select(None);
        }
    }

    fn workflow_select(&mut self, run: Option<String>) {
        self.workflows.selected = run;
        self.workflows.choice = None;
        self.workflows.reason = TextEdit::default();
        self.workflows.error = None;
        self.workflows_refresh();
    }

    /// Asks the engine to change a run, then reads the page again.
    fn workflow_action<M: ochre_wire::Method + 'static>(&mut self, params: M::Params) {
        if !self.workflows.available {
            return;
        }
        self.call_then::<M>(params, |state, done| {
            state.workflows.error = done.err();
            state.workflows.choice = None;
            state.workflows.reason = TextEdit::default();
            state.workflows_refresh();
        });
    }

    fn workflow_answer(
        &mut self,
        run: String,
        wait: String,
        choice: String,
        reason: Option<String>,
    ) {
        let mut value = json!({ "choice": choice });
        if let Some(r) = reason {
            value["reason"] = json!(r);
        }
        self.workflow_action::<method::WorkflowSignal>(Signal { run, wait, value });
    }

    fn open_definitions(&mut self) {
        if !self.workflows.available {
            return;
        }
        self.workflows.defs = Some(Box::new(Definitions {
            files: Vec::new(),
            current: None,
            text: TextEdit::default(),
            name: TextEdit::default(),
            creating: false,
            dirty: false,
            message: None,
        }));
        self.call_then::<method::WorkflowDefinitions>(Default::default(), |state, files| {
            if let Some(d) = state.workflows.defs.as_mut() {
                d.files = files.unwrap_or_default();
            }
        });
    }

    fn definitions_pick(&mut self, file: Option<&str>) {
        let Some(d) = self.workflows.defs.as_mut() else {
            return;
        };
        d.message = None;
        d.dirty = false;
        match file {
            Some(f) => {
                d.creating = false;
                d.current = Some(f.to_owned());
                let src = d
                    .files
                    .iter()
                    .find(|x| x.file == f)
                    .map(|x| x.source.clone())
                    .unwrap_or_default();
                d.text = crate::app::seeded_edit(Some(&src));
            }
            None => {
                d.creating = true;
                d.current = None;
                d.name = crate::app::seeded_edit(Some("my-workflow.ts"));
                d.text = crate::app::seeded_edit(Some(STARTER));
            }
        }
    }

    fn definitions_save(&mut self) {
        if !self.workflows.available {
            return;
        }
        let Some(d) = self.workflows.defs.as_ref() else {
            return;
        };
        let file = if d.creating {
            d.name.text.trim().to_owned()
        } else {
            d.current.clone().unwrap_or_default()
        };
        let source = d.text.text.clone();
        let named = file.clone();
        self.call_then::<method::WorkflowDefinitionSave>(
            SaveDefinition {
                file: file.clone(),
                source,
            },
            move |state, saved| {
                let Some(d) = state.workflows.defs.as_mut() else {
                    return;
                };
                match saved {
                    Ok(_) => {
                        d.message = Some((true, t!("Saved and running")));
                        d.dirty = false;
                        d.creating = false;
                        d.current = Some(named);
                    }
                    Err(e) => d.message = Some((false, e)),
                }
                state.call_then::<method::WorkflowDefinitions>(
                    Default::default(),
                    |state, files| {
                        if let Some(d) = state.workflows.defs.as_mut() {
                            d.files = files.unwrap_or_default();
                        }
                    },
                );
                state.workflows_refresh();
            },
        );
    }

    fn definitions_delete(&mut self) {
        if !self.workflows.available {
            return;
        }
        let Some(d) = self.workflows.defs.as_ref() else {
            return;
        };
        let Some(file) = d.current.clone() else {
            return;
        };
        self.call_then::<method::WorkflowDefinitionDelete>(
            DeleteDefinition { file },
            |state, deleted| {
                let Some(d) = state.workflows.defs.as_mut() else {
                    return;
                };
                match deleted {
                    Ok(_) => {
                        d.current = None;
                        d.text = TextEdit::default();
                        d.message = None;
                    }
                    Err(e) => d.message = Some((false, e)),
                }
                state.call_then::<method::WorkflowDefinitions>(
                    Default::default(),
                    |state, files| {
                        if let Some(d) = state.workflows.defs.as_mut() {
                            d.files = files.unwrap_or_default();
                        }
                    },
                );
            },
        );
    }
}

// ---- views -------------------------------------------------------------------------------------

fn icon_button(
    i: &'static rune::Icon,
    label: &str,
    kit: &Kit,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| f(state))
        .child(rune::icon(i, 15.0).color(kit.c.icon_muted))
}

fn muted(message: String, kit: &Kit) -> El {
    col().w_full().py(48.0).center().child(
        text(message)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
    )
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let p = &state.workflows;
    let editing = p.defs.is_some();
    let breadcrumb = row()
        .gap(6.0)
        .center_y()
        .child(
            text(jsx!("Workflows"))
                .font(kit.ty.ui_medium)
                .color(if editing {
                    kit.c.text_muted
                } else {
                    kit.c.text_base
                }),
        )
        .children(editing.then(|| {
            row()
                .gap(6.0)
                .center_y()
                .child(text("/").font(kit.ty.ui).color(kit.c.text_faint))
                .child(
                    text(t!("Definitions"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
        }));
    let mut right = row().gap(8.0).center_y();
    if !editing {
        let needs = p
            .runs
            .iter()
            .filter(|r| !r.is_ended() && p.needs_you(r))
            .count();
        let running = p
            .runs
            .iter()
            .filter(|r| !r.is_ended() && !p.needs_you(r))
            .count();
        let labels = [t!("Needs you"), t!("Running"), t!("All")];
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let index = match p.filter {
            Filter::NeedsYou => 0,
            Filter::Running => 1,
            Filter::All => 2,
        };
        right = right
            .child(
                text(format!("{needs} · {running}"))
                    .font(kit.ty.small)
                    .color(kit.c.text_faint),
            )
            .child(
                SegmentedControl::new(&labels, Some(index))
                    .label(t!("Which runs"))
                    .fit()
                    .on_pick(|state: &mut AppState, i, _| {
                        state.workflows.filter =
                            [Filter::NeedsYou, Filter::Running, Filter::All][i];
                    })
                    .build(kit)
                    .key("workflows-filter"),
            )
            .child(
                Button::new(t!("Definitions"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.open_definitions())
                    .build(kit)
                    .key("workflows-definitions"),
            );
    } else {
        right = right.child(
            Button::new(t!("Workflows"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.workflows.defs = None)
                .build(kit)
                .key("workflows-back"),
        );
    }

    if state.compact() {
        let detail = state.workflow_detail_open();
        let title = if editing {
            t!("Definitions")
        } else {
            jsx!("Workflows")
        };
        let body = if !p.enabled {
            off_message(kit)
        } else if editing {
            definitions_view(state, kit)
        } else {
            runs_view(state, kit)
        };
        return col()
            .key("workflows-page")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(crate::compact::bar(state, kit, &title, None))
            .children((!detail).then(|| row().w_full().px(12.0).pt(8.0).child(right.flex_wrap())))
            .child(body);
    }
    let right = right.child(icon_button(
        &icons::CLOSE,
        &t!("Close the pane"),
        kit,
        |state| state.close_workflows(),
    ));
    let header = row()
        .w_full()
        .h(48.0)
        .pl(20.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(breadcrumb.grow(1.0).shrink().min_w(0.0))
        .child(right);
    let body = if !p.enabled {
        off_message(kit)
    } else if editing {
        definitions_view(state, kit)
    } else {
        runs_view(state, kit)
    };
    col()
        .key("workflows-page")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(kit.c.bg_base)
        .child(header)
        .child(body)
}

fn off_message(kit: &Kit) -> El {
    col()
        .w_full()
        .grow(1.0)
        .py(48.0)
        .gap(8.0)
        .center()
        .child(
            text(t!("Workflows are off"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!(
                "Turn them on for this server in Settings → Labs → Workflows."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        )
        .child(
            Button::new(t!("Labs"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| {
                    state.open_settings();
                    state.settings_page = crate::settings_view::page_index("Labs");
                })
                .build(kit)
                .key("workflows-open-labs"),
        )
}

fn status_color(status: &str, kit: &Kit) -> rune::Color {
    match status {
        "completed" | "done" => kit.c.success.fg,
        "paused" | "failed" => kit.c.danger.fg,
        "waiting" | "running" => kit.c.warning.fg,
        "cancelled" | "stopped" | "skipped" => kit.c.icon_faint,
        _ => kit.c.info.fg,
    }
}

fn runs_view(state: &AppState, kit: &Kit) -> El {
    let p = &state.workflows;
    let list = p.shown();
    let skipped = p.runs.iter().filter(|r| r.status == "skipped").count();
    let mut items = col().w_full().gap(2.0).padding(8.0);
    if list.is_empty() {
        items = items.child(muted(
            if p.runs.is_empty() {
                t!("No workflow runs yet")
            } else {
                t!("No questions of this kind wait on you.")
            },
            kit,
        ));
    }
    for run in list {
        let selected = p.selected.as_deref() == Some(run.id.as_str());
        let id = run.id.clone();
        let needs = !run.is_ended() && p.needs_you(run);
        let sub = [run.workflow.as_str(), run.detail.as_deref().unwrap_or("")]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ");
        let mut line = row().gap(8.0).center_y().child(
            col()
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(status_color(&run.status, kit)),
        );
        line = line.child(
            text(run.title.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
        if needs {
            line = line.child(
                text(t!("Needs you"))
                    .font(kit.ty.small)
                    .color(kit.c.warning.fg),
            );
        } else {
            line = line.child(
                text(run.status.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        items = items.child(
            col()
                .key(format!("workflow-run-{}", run.id))
                .role("button")
                .label(run.title.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(2.0)
                .radius(kit.radius.md)
                .fill(if selected {
                    kit.c.layer_02
                } else {
                    kit.c.bg_base
                })
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.workflow_select(Some(id.clone())))
                .child(line)
                .child(
                    text(sub)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        );
    }
    if skipped > 0 || p.show_skipped {
        let label = if p.show_skipped {
            t!("Hide skipped")
        } else {
            t!("Show {count} skipped", count = skipped)
        };
        items = items.child(
            Button::new(label)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(|state: &mut AppState| {
                    state.workflows.show_skipped = !state.workflows.show_skipped;
                    state.workflows_refresh();
                })
                .build(kit)
                .key("workflows-skipped"),
        );
    }
    let compact = state.compact();
    let left = col().key("workflows-list");
    let left = if compact {
        left.w_full().grow(1.0).shrink().min_h(0.0)
    } else {
        left.w(380.0).h_full()
    }
    .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
    .scroll(rune::ScrollSpec::default())
    .child(items);
    let right = match &p.view {
        Some(view) => feed(state, view, kit),
        None => muted(
            if p.runs.is_empty() {
                t!("No workflow runs yet")
            } else {
                String::new()
            },
            kit,
        ),
    };
    let detail = state.workflow_detail_open();
    if compact && !detail {
        return left;
    }
    let body = row().w_full().grow(1.0).min_h(0.0);
    body.children((!compact).then_some(left)).child(
        col()
            .key("workflows-feed")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .scroll(rune::ScrollSpec::default())
            .child(right),
    )
}

fn short(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if s.chars().count() > 240 {
        format!("{}…", s.chars().take(239).collect::<String>())
    } else {
        s
    }
}

fn feed(state: &AppState, view: &RunView, kit: &Kit) -> El {
    let p = &state.workflows;
    let run = &view.run;
    let mut head = col().w_full().px(20.0).pt(16.0).pb(8.0).gap(6.0);
    let mut actions = row().gap(8.0).center_y();
    let id = run.id.clone();
    if run.status == "paused" {
        let resume_id = id.clone();
        actions = actions.child(
            Button::new(t!("Resume"))
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| {
                    let id = resume_id.clone();
                    state.workflow_action::<method::WorkflowResume>(IdParams { id });
                })
                .build(kit)
                .key("workflow-resume"),
        );
    }
    if !run.is_ended() {
        let cancel_id = id.clone();
        actions = actions.child(
            Button::new(t!("Cancel run"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| {
                    let id = cancel_id.clone();
                    state.workflow_action::<method::WorkflowCancel>(IdParams { id });
                })
                .build(kit)
                .key("workflow-cancel"),
        );
    }
    head = head.child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                col()
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(status_color(&run.status, kit)),
            )
            .child(
                text(run.title.clone())
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(actions),
    );
    head = head.child(
        text(format!(
            "{} · v{} · {}{}",
            run.workflow,
            run.version,
            run.status,
            run.detail
                .as_deref()
                .map(|d| format!(" · {d}"))
                .unwrap_or_default()
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap(),
    );
    if !run.tags.is_empty() {
        head = head.child(
            text(run.tags.join(", "))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    if view.retired {
        head = head.child(
            text(t!("This run is not here"))
                .font(kit.ty.small)
                .color(kit.c.warning.fg),
        );
    }
    if let Some(e) = p
        .error
        .as_ref()
        .or(run.error.as_ref().filter(|_| run.status == "paused"))
    {
        head = head.child(
            text(e.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let mut body = col().w_full().px(20.0).pb(24.0).gap(6.0);
    for step in &view.steps {
        body = body.child(step_row(state, view, step, kit));
    }
    if let Some(r) = run.result.as_ref().filter(|_| run.is_ended()) {
        body = body.child(
            text(short(r))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .pt(8.0),
        );
    }
    col().w_full().child(head).child(body)
}

fn step_row(state: &AppState, view: &RunView, step: &StepView, kit: &Kit) -> El {
    let p = &state.workflows;
    let run_id = view.run.id.clone();
    let mut card = col()
        .key(format!("workflow-step-{}", step.name))
        .w_full()
        .padding(10.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01);
    let mut line = row()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(status_color(&step.status, kit)),
        )
        .child(
            text(step.name.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(format!(
                "{}{}",
                step.kind,
                if step.attempts > 1 {
                    format!(" · {} tries", step.attempts)
                } else {
                    String::new()
                }
            ))
            .font(kit.ty.small)
            .color(kit.c.text_faint),
        );
    if step.kind == "agent"
        && let Some(thread) = step.thread.clone()
    {
        line = line.child(
            Button::new(t!("Open as a full thread"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.workflows.open = false;
                    state.select_thread(ochre_core::ThreadId::from(thread.as_str()), tx);
                })
                .build(kit)
                .key(format!("workflow-thread-{}", step.name)),
        );
    }
    card = card.child(line);
    if let Some(d) = &step.detail {
        card = card.child(
            text(d.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    if let Some(b) = &step.brief {
        card = card.child(
            text(b.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    if let Some(r) = &step.result {
        card = card.child(
            text(short(r))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    if let Some(e) = &step.error {
        card = card.child(
            text(e.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    if let Some(q) = p
        .questions
        .iter()
        .find(|q| q.run_id == run_id && q.name == step.name)
    {
        card = card.child(question_card(state, q, kit));
    }
    card
}

fn question_card(state: &AppState, q: &Question, kit: &Kit) -> El {
    let p = &state.workflows;
    let mut card = col()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(kit.c.layer_02)
        .child(
            text(t!("Needs you"))
                .font(kit.ty.small_medium)
                .color(kit.c.warning.fg),
        )
        .child(
            text(q.title.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap(),
        );
    if let Some(label) = q.kind_label.as_ref() {
        card = card.child(
            text(label.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for link in &q.links {
        if let (Some(label), Some(url)) = (link["label"].as_str(), link["url"].as_str()) {
            let url = url.to_owned();
            card = card.child(
                Button::new(label.to_owned())
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                        let _ = tx.open_url(&url);
                    })
                    .build(kit),
            );
        }
    }
    let mut choices = row().gap(8.0).wrap();
    for c in &q.choices {
        let Some(choice) = c.as_str() else { continue };
        let detail = q
            .details
            .iter()
            .find(|d| d["value"] == choice)
            .cloned()
            .unwrap_or(Value::Null);
        let needs_reason = detail["requireReason"] == true;
        let (run, wait, picked) = (q.run_id.clone(), q.name.clone(), choice.to_owned());
        let selected = p.choice.as_ref().is_some_and(|(_, c)| c == choice);
        choices = choices.child(
            Button::new(choice.to_owned())
                .control_size(ControlSize::Small)
                .variant(if selected {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |state: &mut AppState| {
                    if needs_reason {
                        state.workflows.choice = Some((wait.clone(), picked.clone()));
                    } else {
                        state.workflow_answer(run.clone(), wait.clone(), picked.clone(), None);
                    }
                })
                .build(kit)
                .key(format!("workflow-choice-{choice}")),
        );
        if let Some(d) = detail["description"].as_str() {
            card = card.child(
                text(d.to_owned())
                    .font(kit.ty.small)
                    .color(kit.c.text_faint)
                    .wrap(),
            );
        }
    }
    card = card.child(choices);
    if let Some((wait, choice)) = p.choice.clone()
        && wait == q.name
    {
        let (run, w, c) = (q.run_id.clone(), q.name.clone(), choice);
        card = card
            .child(
                TextArea::new(&p.reason)
                    .label(t!("Reason"))
                    .placeholder(t!("Reason"))
                    .width(None)
                    .auto_grow(2, 5)
                    .on_edit(|state: &mut AppState| &mut state.workflows.reason)
                    .build(kit)
                    .key("workflow-reason"),
            )
            .child(
                Button::new(t!("Answer"))
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        let reason = state.workflows.reason.text.trim().to_owned();
                        if reason.is_empty() {
                            state.workflows.error =
                                Some(t!("\"{choice}\" needs a reason.", choice = c.clone()));
                        } else {
                            state.workflow_answer(run.clone(), w.clone(), c.clone(), Some(reason));
                        }
                    })
                    .build(kit)
                    .key("workflow-answer"),
            );
    }
    let (run, wait) = (q.run_id.clone(), q.name.clone());
    card.child(
        Button::new(t!("Withdraw"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .on_press(move |state: &mut AppState| {
                let (r, w) = (run.clone(), wait.clone());
                state.workflow_action::<method::WorkflowWithdraw>(Withdraw { run: r, wait: w });
            })
            .build(kit)
            .key("workflow-withdraw"),
    )
}

// ---- definitions -------------------------------------------------------------------------------

fn definitions_view(state: &AppState, kit: &Kit) -> El {
    let Some(d) = state.workflows.defs.as_ref() else {
        return col();
    };
    let mut files = col().w_full().gap(2.0).padding(8.0).child(
        Button::new(t!("New file"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press(|state: &mut AppState| state.definitions_pick(None))
            .build(kit)
            .key("workflow-new-file"),
    );
    if d.files.is_empty() {
        files = files.child(muted(t!("Defines no workflows"), kit));
    }
    for f in &d.files {
        let name = f.file.clone();
        let selected = d.current.as_deref() == Some(f.file.as_str()) && !d.creating;
        let status = if f.error.is_some() {
            t!("Does not load")
        } else {
            f.workflows
                .iter()
                .map(|w| w.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        };
        files = files.child(
            col()
                .key(format!("workflow-file-{}", f.file))
                .role("button")
                .label(f.file.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(2.0)
                .radius(kit.radius.md)
                .fill(if selected {
                    kit.c.layer_02
                } else {
                    kit.c.bg_base
                })
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.definitions_pick(Some(&name)))
                .child(
                    text(f.file.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(status)
                        .font(kit.ty.small)
                        .color(if f.error.is_some() {
                            kit.c.danger.fg
                        } else {
                            kit.c.text_muted
                        })
                        .truncate(),
                ),
        );
    }
    let compact = state.compact();
    let left = col();
    let left = if compact {
        left.w_full().max_h(200.0)
    } else {
        left.w(300.0).h_full()
    }
    .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
    .scroll(rune::ScrollSpec::default())
    .child(files);
    let mut editor = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .padding(16.0)
        .gap(10.0);
    if d.creating || d.current.is_some() {
        if d.creating {
            editor = editor.child(
                TextInput::new(&d.name)
                    .label(t!("File name"))
                    .placeholder("my-workflow.ts")
                    .width(Some(320.0))
                    .on_edit(|state: &mut AppState| {
                        &mut state
                            .workflows
                            .defs
                            .as_mut()
                            .expect("the editor is open while its field shows")
                            .name
                    })
                    .build(kit)
                    .key("workflow-file-name"),
            );
        }
        if let Some(e) = d
            .current
            .as_ref()
            .and_then(|c| d.files.iter().find(|f| &f.file == c))
            .and_then(|f| f.error.clone())
        {
            editor = editor.child(text(e).font(kit.ty.small).color(kit.c.danger.fg).wrap());
        }
        editor = editor.child(source_field(d, kit));
        let mut buttons = row().gap(8.0).center_y().child(
            Button::new(if d.creating { t!("Create") } else { t!("Save") })
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| state.definitions_save())
                .build(kit)
                .key("workflow-save"),
        );
        if !d.creating {
            buttons = buttons.child(
                Button::new(t!("Delete"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.definitions_delete())
                    .build(kit)
                    .key("workflow-delete"),
            );
        }
        if d.dirty {
            buttons = buttons.child(
                text(t!("Unsaved changes"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        editor = editor.child(buttons);
        if let Some((ok, m)) = &d.message {
            editor = editor.child(
                text(m.clone())
                    .font(kit.ty.small)
                    .color(if *ok {
                        kit.c.success.fg
                    } else {
                        kit.c.danger.fg
                    })
                    .wrap(),
            );
        }
    } else {
        editor = editor.child(muted(t!("Open the file"), kit));
    }
    let halves = if compact { col() } else { row() };
    halves
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(left)
        .child(editor)
}

/// The definitions text with TypeScript colours, as the file viewer colours it: the field
/// grows with the text inside a bordered, scrolling box.
fn source_field(d: &Definitions, kit: &Kit) -> El {
    let mono = kit.ty.mono;
    let highlights = rune_kit::syntax::highlight(Some("typescript"), &d.text.text);
    let spans = rune_kit::syntax::SyntaxTheme::from_kit(kit).spans(&highlights, 0);
    let field = rune::text_input(&d.text, mono)
        .key("workflow-source")
        .label(t!("Definitions"))
        .focusable(true)
        .color(kit.c.text_base)
        .spans(spans)
        .w_full()
        .on_edit(|state: &mut AppState| {
            let d = state
                .workflows
                .defs
                .as_mut()
                .expect("the editor is open while its field shows");
            d.dirty = true;
            &mut d.text
        })
        // A code editor breaks lines on Return.
        .on_submit(|state: &mut AppState, _tx: &mut Tx| {
            if let Some(d) = state.workflows.defs.as_mut() {
                d.text.insert("\n");
                d.dirty = true;
            }
        });
    col()
        .key("workflow-source-box")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(240.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_base)
        .fill(kit.c.layer_01)
        .scroll(rune::ScrollSpec::default())
        .child(col().w_full().padding(10.0).child(field))
}

impl AppState {
    /// Asks the host for the title of the run the open thread belongs to, once per run.
    pub(crate) fn load_workflow_chip_title(&mut self) {
        let Some(link) = self
            .thread
            .as_ref()
            .and_then(|thread| thread.summary.thread.workflow.as_ref())
        else {
            return;
        };
        let run_id = link.run_id.clone();
        if !self.workflows.chip_asked.insert(run_id.clone()) {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let title = client
                .call::<method::WorkflowsViewMethod>(ViewParams {
                    show_skipped: false,
                    selected: Some(run_id.clone()),
                })
                .await
                .ok()
                .and_then(|view| view.view)
                .map(|view| view.run.title);
            crate::app::Incoming::WorkflowChipTitle(run_id, title)
        });
    }

    pub(crate) fn workflow_chip_title(&mut self, run_id: String, title: Option<String>) {
        // A run the host does not know keeps the chip's id as its name.
        if let Some(title) = title {
            self.workflows.chip_titles.insert(run_id, title);
        }
    }
}

/// The header chip of a workflow agent's thread: back to its run.
pub(crate) fn thread_chip(state: &AppState, kit: &Kit) -> Option<El> {
    let link = state.thread.as_ref()?.summary.thread.workflow.clone()?;
    let title = state
        .workflows
        .chip_titles
        .get(&link.run_id)
        .cloned()
        .unwrap_or_else(|| link.run_id.clone());
    let run = link.run_id;
    Some(
        row()
            .key("workflow-thread-chip")
            .role("button")
            .label(title.clone())
            .focusable(true)
            .h(tap(26.0))
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| state.open_workflow_run(&run))
            .child(rune::icon(&icons::WORKFLOW, 13.0).color(kit.c.icon_muted))
            .child(
                text(title)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .truncate(),
            ),
    )
}

/// The Labs rows: the switch, and how many skipped runs each workflow keeps.
pub(crate) fn labs_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    use crate::settings_view::{plain_row, switch_row};
    let on = state.settings.workflows_enabled;
    let mut rows = vec![
        plain_row(
            kit,
            &t!("Workflows"),
            Some(&t!(
                "Run multi-step workflows from files in the workflows folder of this server's T3 home. Open them from the command palette. While off, nothing in that folder runs; runs wait until it is on again."
            )),
            switch_row(&t!("Workflows"), on, |state: &mut AppState| {
                state.settings.workflows_enabled = !state.settings.workflows_enabled;
                state.save_settings();
            })
            .build(kit),
        )
        .key("settings-workflows"),
    ];
    if on {
        let kept = state.settings.workflow_skipped_runs_kept;
        rows.push(
            plain_row(
                kit,
                &t!("Skipped runs kept"),
                Some(&t!(
                    "How many skipped runs each workflow keeps in its history. Older skipped runs are deleted; runs that did something are always kept."
                )),
                row()
                    .gap(4.0)
                    .center_y()
                    .child(step_button("-", kit, move |s: &mut AppState| {
                        s.settings.workflow_skipped_runs_kept = kept.saturating_sub(50);
                        s.save_settings();
                    }))
                    .child(
                        text(kept.to_string())
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base)
                            .w(48.0),
                    )
                    .child(step_button("+", kit, move |s: &mut AppState| {
                        s.settings.workflow_skipped_runs_kept = (kept + 50).min(10_000);
                        s.save_settings();
                    })),
            )
            .key("settings-workflow-skipped"),
        );
    }
    rows
}

fn step_button(label: &str, kit: &Kit, f: impl Fn(&mut AppState) + 'static) -> El {
    Button::new(label.to_owned())
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(f)
        .build(kit)
}
