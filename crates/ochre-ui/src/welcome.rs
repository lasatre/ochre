//! First run, after T3's `WelcomePage` and `firstRun.logic.ts`: a Welcome page that lists the
//! agents found on this computer, shown once when Ochre starts with nothing in it. Each part of
//! the page is a band (its label on the left, its rows on the right); Agents is the first and
//! Projects (`welcome_projects.rs`) the second.

use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::auth::Target;
use rune::{El, TextStyle, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// What Welcome keeps while it is open.
#[derive(Default)]
pub(crate) struct WelcomePage {
    /// The "Add more agents" fold; `None` until the user or the first finished check decides.
    pub(crate) more_open: Option<bool>,
    /// The install or sign-in terminal under the Agents band.
    pub(crate) terminal: Option<Box<crate::welcome_terminal::SetupTerminal>>,
    /// The Projects band.
    pub(crate) projects: crate::welcome_projects::Band,
}

/// T3's `FirstRunDecision`, from what Ochre has on disk when it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstRun {
    /// Show Welcome.
    Welcome,
    /// Go straight to the app.
    App,
    /// Go straight to the app, and remember that setup is done.
    AppAndComplete,
}

/// T3's `resolveFirstRunDecision`. Ochre has no bootstrap project, so a workspace is fresh when
/// it has no project and no thread (archived ones count).
pub(crate) fn first_run(completed: bool, projects: usize, threads: usize) -> FirstRun {
    if completed {
        FirstRun::App
    } else if projects == 0 && threads == 0 {
        FirstRun::Welcome
    } else {
        FirstRun::AppAndComplete
    }
}

/// T3's `getOnboardingProviderState` order of states, for one agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentState {
    Checking,
    Disabled,
    Install,
    SignIn,
    Ready,
    Attention,
}

/// What a finished check found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Report {
    pub(crate) installed: bool,
    pub(crate) needs_sign_in: bool,
    /// Launches and answers, with nothing to report.
    pub(crate) healthy: bool,
}

pub(crate) fn agent_state(enabled: bool, report: Option<Report>) -> AgentState {
    if !enabled {
        return AgentState::Disabled;
    }
    let Some(report) = report else {
        return AgentState::Checking;
    };
    if !report.installed {
        AgentState::Install
    } else if report.needs_sign_in {
        AgentState::SignIn
    } else if report.healthy {
        AgentState::Ready
    } else {
        AgentState::Attention
    }
}

/// The agents Welcome signs in with a command in its terminal: the installable ones, and Muse
/// Code (T3 gives it no installer, but its sign-in is `muse login`).
fn signs_in_in_terminal(target: &Target) -> bool {
    installable(target) || matches!(target, Target::Builtin(ProviderKind::Muse))
}

/// The agents Welcome sets up in a terminal.
fn installable(target: &Target) -> bool {
    matches!(
        target,
        Target::Builtin(ProviderKind::ClaudeCode | ProviderKind::Codex | ProviderKind::Pi)
    )
}

#[derive(Clone, Debug)]
pub(crate) struct Agent {
    pub(crate) target: Target,
    pub(crate) name: String,
    pub(crate) state: AgentState,
    /// The check's own explanation (T3's `provider.message`).
    pub(crate) message: Option<String>,
}

impl Agent {
    /// T3 shows Install or Set up for Claude Code and Codex, so those need no "Not installed".
    fn installable(&self) -> bool {
        installable(&self.target)
    }
}

/// T3's `groupWelcomeAgents`: agents already on the computer (ready, then sign-in, then
/// attention, each by name) and agents to add (by name). One still being checked is listed with
/// the ones to add, so a slow check never drops an agent.
pub(crate) struct Groups {
    pub(crate) checking: bool,
    pub(crate) ready_count: usize,
    pub(crate) found: Vec<Agent>,
    pub(crate) available: Vec<Agent>,
}

pub(crate) fn group(agents: Vec<Agent>) -> Groups {
    let rank = |s: AgentState| match s {
        AgentState::Ready => 0,
        AgentState::SignIn => 1,
        _ => 2,
    };
    let by_name = |a: &Agent, b: &Agent| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    let checking = agents.iter().any(|a| a.state == AgentState::Checking);
    let ready_count = agents
        .iter()
        .filter(|a| a.state == AgentState::Ready)
        .count();
    let (mut found, mut available): (Vec<_>, Vec<_>) = agents.into_iter().partition(|a| {
        matches!(
            a.state,
            AgentState::Ready | AgentState::SignIn | AgentState::Attention
        )
    });
    found.sort_by(|a, b| {
        rank(a.state)
            .cmp(&rank(b.state))
            .then_with(|| by_name(a, b))
    });
    available.sort_by(by_name);
    Groups {
        checking,
        ready_count,
        found,
        available,
    }
}

/// T3's `getProviderSummary` headline, for the states Welcome shows one for.
fn headline(state: AgentState) -> String {
    match state {
        AgentState::Checking => t!("Checking provider status"),
        AgentState::Disabled => t!("Disabled"),
        AgentState::Install => t!("Not found", context = "provider status, CLI is missing"),
        AgentState::SignIn => t!("Not authenticated"),
        AgentState::Ready => t!("Available"),
        AgentState::Attention => t!("Needs attention"),
    }
}

/// One sentence: a language words "this computer" in the case the verb needs.
fn setting_up(kit: &Kit) -> El {
    text(t!("Setting up this computer."))
        .font(kit.ty.ui)
        .color(kit.c.text_muted)
}

/// A translated sentence with one substituted value styled: the value's span is found in the
/// finished text, wherever the language put it.
pub(crate) fn rich_with(
    line: String,
    value: &str,
    style: impl FnOnce(rune::Span) -> rune::Span,
) -> El {
    let spans = line
        .find(value)
        .filter(|_| !value.is_empty())
        .map(|start| vec![style(rune::Span::new(start, start + value.len()))])
        .unwrap_or_default();
    rune::rich(line, spans)
}

/// The line under an agent's name (T3's `AgentRow`); none in the compact grid, where the button
/// carries the state.
pub(crate) fn detail(agent: &Agent, compact: bool) -> Option<String> {
    match agent.state {
        AgentState::Install if agent.installable() => None,
        AgentState::Install => Some(t!("Not installed")),
        _ if compact => None,
        AgentState::Ready | AgentState::Checking => None,
        AgentState::Attention => Some(
            agent
                .message
                .clone()
                .unwrap_or_else(|| headline(agent.state)),
        ),
        state => Some(headline(state)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    TurnOn,
    SignIn,
    Details,
    SetUp,
    /// Opens the install terminal (T3's `TerminalAction`).
    Install,
}

impl Action {
    pub(crate) fn label(self) -> String {
        match self {
            Action::TurnOn => jsx!("Turn on"),
            Action::SignIn => t!("Sign in"),
            Action::Details => t!("Details"),
            Action::SetUp => jsx!("Set up"),
            Action::Install => t!("Install"),
        }
    }
}

/// The one action an agent offers, the same in the list and in the grid; ready and checking
/// agents show a status instead.
pub(crate) fn action(agent: &Agent) -> Option<Action> {
    match agent.state {
        AgentState::Disabled => Some(Action::TurnOn),
        AgentState::SignIn => Some(Action::SignIn),
        AgentState::Attention => Some(Action::Details),
        AgentState::Install if agent.installable() => Some(Action::Install),
        AgentState::Install => Some(Action::SetUp),
        AgentState::Ready | AgentState::Checking => None,
    }
}

/// T3's `needsInstallOrSignIn`: Install and Sign in open a terminal here instead of Settings.
fn runs_in_terminal(agent: &Agent, action: Action) -> bool {
    match action {
        Action::Install => agent.installable(),
        Action::SignIn => signs_in_in_terminal(&agent.target),
        _ => false,
    }
}

/// The primary button's label (T3's Start button). The import step passes real counts.
pub(crate) fn start_label(importing: bool, selected: usize, new_projects: usize) -> String {
    if importing {
        if selected > 0 {
            t!("Importing…")
        } else {
            t!("Starting…")
        }
    } else if new_projects > 0 {
        t!(
            "{count, plural, one {Import {count} project and start} other {Import {count} projects and start}}",
            count = new_projects
        )
    } else if selected > 0 {
        t!("Import threads and start")
    } else {
        t!("Start", context = "verb, finishes setup")
    }
}

const BODY_WIDTH: f32 = 768.0;

fn tag(target: &Target) -> String {
    target.key()
}

fn agent_icon(kit: &Kit, target: &Target, size: f32, quiet: bool) -> El {
    let (icon, tint) = match target {
        Target::Builtin(kind) => crate::model_picker::provider_icon(*kind),
        Target::Agent(_) => (&icons::ACP_REGISTRY, kit.c.text_muted),
    };
    rune::icon(icon, size).color(if quiet { kit.c.text_muted } else { tint })
}

pub(crate) fn icon_slot(child: El) -> El {
    row().size(20.0, 20.0).center().child(child)
}

fn action_button(state: &AppState, kit: &Kit, agent: &Agent, action: Action) -> El {
    let target = agent.target.clone();
    let mut button = Button::new(action.label())
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline);
    if runs_in_terminal(agent, action) {
        button = button.icon(&icons::TERMINAL);
        // One terminal per agent: its button waits until that one is closed.
        if state.welcome_terminal_open_for(&agent.target) {
            button = button.disabled(true);
        }
    }
    let button = button.on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
        state.welcome_act(&target, action, tx)
    });
    button
        .build(kit)
        .label(t!(
            "{action}: {agent}",
            action = action.label(),
            agent = agent.name.clone()
        ))
        .key(format!("welcome-agent-action-{}", tag(&agent.target)))
}

fn agent_row(state: &AppState, kit: &Kit, agent: &Agent, compact: bool) -> El {
    let icon = agent_icon(kit, &agent.target, if compact { 16.0 } else { 18.0 }, false);
    let name_style = if compact { kit.ty.ui } else { kit.ty.ui_medium };
    let mut body = col().grow(1.0).shrink().min_w(0.0).child(
        text(agent.name.clone())
            .font(name_style)
            .color(kit.c.text_base)
            .truncate(),
    );
    if let Some(line) = detail(agent, compact) {
        body = body.child(
            text(line)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .max_lines(2),
        );
    }
    let status = match agent.state {
        AgentState::Ready => row()
            .gap(6.0)
            .center_y()
            .child(glyph(&icons::CHECK, 14.0, kit.c.success.fg))
            .child(
                text(jsx!("Ready", context = "agent status"))
                    .font(kit.ty.small_medium)
                    .color(kit.c.success.fg),
            ),
        AgentState::Checking => row().child(
            text(jsx!("Checking…"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        ),
        _ => match action(agent) {
            Some(a) => row().child(action_button(state, kit, agent, a)),
            None => row(),
        },
    };
    row()
        .key(format!("welcome-agent-{}", tag(&agent.target)))
        .w_full()
        .min_h(if compact { 36.0 } else { 40.0 })
        .py(if compact { 0.0 } else { 4.0 })
        .gap(12.0)
        .center_y()
        .child(icon_slot(icon))
        .child(body)
        .child(status)
}

/// A band: its label on the left, its rows on the right.
pub(crate) fn band(kit: &Kit, title: &str, rows: Vec<El>) -> El {
    row()
        .w_full()
        .py(16.0)
        .gap(40.0)
        .items_start()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .border_layout()
        .child(
            col()
                .w(96.0)
                .child(text(title).font(kit.ty.ui.lh(40.0)).color(kit.c.text_muted)),
        )
        .child(col().grow(1.0).shrink().min_w(0.0).children(rows))
}

/// A quiet preview of what the fold holds: up to six available agents and the registry.
fn logo_stack(kit: &Kit, available: &[Agent]) -> El {
    let mut stack = row().gap(8.0).center_y().opacity(0.6);
    for agent in available.iter().take(6) {
        stack = stack.child(agent_icon(kit, &agent.target, 14.0, true));
    }
    stack.child(rune::icon(&icons::ACP_REGISTRY, 14.0).color(kit.c.text_muted))
}

fn agents_band(state: &AppState, kit: &Kit, groups: &Groups) -> El {
    let page = state.welcome.as_deref();
    let found = !groups.found.is_empty();
    let open = page.and_then(|p| p.more_open).unwrap_or(false);
    let mut rows: Vec<El> = groups
        .found
        .iter()
        .map(|agent| agent_row(state, kit, agent, false))
        .collect();
    if groups.checking && !found {
        rows.push(
            text(t!("Checking this computer…"))
                .font(kit.ty.ui.lh(40.0))
                .color(kit.c.text_muted),
        );
    }
    let mut trigger = row()
        .key("welcome-add-more")
        .role("button")
        .label(if found {
            t!("Add more agents")
        } else {
            t!("Set up an agent")
        })
        .focusable(true)
        .w_full()
        .min_h(40.0)
        .gap(12.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(|state: &mut AppState| state.welcome_toggle_more())
        .child(icon_slot(glyph(&icons::PLUS, 16.0, kit.c.text_muted)))
        .child(
            text(if found {
                t!("Add more agents")
            } else {
                t!("Set up an agent")
            })
            .font(kit.ty.ui)
            .color(if found {
                kit.c.text_muted
            } else {
                kit.c.text_base
            }),
        );
    if !open {
        trigger = trigger.child(logo_stack(kit, &groups.available));
    }
    trigger = trigger.child(el().grow(1.0)).child(glyph(
        if open {
            &icons::CHEVRON_UP
        } else {
            &icons::CHEVRON_DOWN
        },
        16.0,
        kit.c.text_muted,
    ));
    rows.push(trigger);
    if open {
        let mut left = col().grow(1.0).w(0.0);
        let mut right = col().grow(1.0).w(0.0);
        for (i, agent) in groups.available.iter().enumerate() {
            let cell = agent_row(state, kit, agent, true);
            if i % 2 == 0 {
                left = left.child(cell);
            } else {
                right = right.child(cell);
            }
        }
        rows.push(
            row()
                .w_full()
                .gap(32.0)
                .items_start()
                .child(left)
                .child(right),
        );
        rows.push(
            row()
                .w_full()
                .min_h(36.0)
                .gap(12.0)
                .center_y()
                .child(icon_slot(glyph(
                    &icons::ACP_REGISTRY,
                    16.0,
                    kit.c.text_muted,
                )))
                .child(
                    text(jsx!("More agents in the ACP Registry"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    Button::new(jsx!("Browse"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(|state: &mut AppState| state.open_acp_add())
                        .build(kit)
                        .key("welcome-acp-browse"),
                ),
        );
    }
    rows.extend(crate::cli_path::welcome_row(state, kit));
    if let Some(terminal) = page.and_then(|p| p.terminal.as_deref()) {
        rows.push(crate::welcome_terminal::panel(state, kit, terminal));
    }
    band(kit, &t!("Agents"), rows)
}

/// T3's `NoProjectsHero`, the home page while there is no project and Welcome is closed.
pub(crate) fn no_projects_hero(state: &AppState, kit: &Kit) -> El {
    let scratch = state.scratch.available;
    col()
        .key("no-projects-hero")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .center()
        .child(
            col()
                .w_full()
                .max_w(512.0)
                .px(32.0)
                .py(48.0)
                .items_center()
                .child(
                    text(jsx!("What should we work on?"))
                        .font(TextStyle::new(30.0, 600.0).lh(36.0))
                        .color(kit.c.text_base),
                )
                .child(
                    text(if scratch {
                        t!("Add a project, or start without one.")
                    } else {
                        t!("Add a project to start your first thread.")
                    })
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .pt(4.0),
                )
                .child(
                    row()
                        .mt(24.0)
                        .gap(8.0)
                        .child(
                            Button::new(t!("Add project"))
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Submit)
                                .icon(&icons::PLUS)
                                .on_press_tx(|state: &mut AppState, tx: &mut rune::Tx| {
                                    state.open_add_project(tx)
                                })
                                .build(kit)
                                .key("no-projects-add"),
                        )
                        .children(scratch.then(|| crate::scratch_ui::start_without_button(kit))),
                ),
        )
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let groups = group(state.welcome_agents());
    let ready = groups.ready_count > 0;
    let heading = TextStyle::new(24.0, 600.0).lh(32.0);
    let subtitle = row().pt(6.0).child(setting_up(kit));
    let importing = state.welcome_importing();
    let (selected, new_projects) = state.welcome_counts();
    let start = |key: &'static str, label: String, variant: ButtonVariant| {
        Button::new(label)
            .variant(variant)
            .disabled(importing)
            .on_press(|state: &mut AppState| state.welcome_start())
            .build(kit)
            .key(key)
    };
    let mut footer = row().w_full().mt(24.0).gap(12.0).center_y();
    if ready {
        footer = footer.child(el().grow(1.0));
    } else {
        footer = footer
            .child(start(
                "welcome-start-without-agent",
                jsx!("Start without an agent"),
                ButtonVariant::GhostMuted,
            ))
            .child(el().grow(1.0))
            .child(
                text(jsx!("Set up one agent to start."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
    }
    let primary = Button::new(start_label(importing, selected, new_projects))
        .variant(ButtonVariant::Submit)
        .disabled(!ready || importing);
    let primary = if ready {
        primary.on_press(|state: &mut AppState| state.welcome_start())
    } else {
        primary
    };
    footer = footer.child(primary.build(kit).key("welcome-start"));
    let mut bands = col()
        .w_full()
        .mt(40.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .border_layout()
        .child(agents_band(state, kit, &groups));
    if let Some(projects) = crate::welcome_projects::projects_band(state, kit) {
        bands = bands.child(projects);
    }
    let content = col()
        .w_full()
        .max_w(BODY_WIDTH)
        .px(24.0)
        .pt(80.0 - crate::frame::below(0.0))
        .pb(32.0)
        .child(
            text(jsx!("Welcome to Ochre"))
                .font(heading)
                .color(kit.c.text_base),
        )
        .child(subtitle)
        .child(bands)
        .child(footer);
    col()
        .key("welcome-page")
        .w_full()
        .h_full()
        .pt(crate::frame::below(0.0))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .child(
            col()
                .key("welcome-body")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .items_center()
                .scroll(rune::ScrollSpec::default())
                .child(content),
        )
}

impl AppState {
    /// Decides at startup whether to show Welcome (T3's `FirstRunGate`). Settings are local and
    /// read before the window opens, so T3's "Still connecting" recovery screen has no use here.
    pub(crate) fn first_run_gate(&mut self) {
        let threads = self.threads.len() + self.archived.len();
        match first_run(
            self.settings.onboarding_completed_at.is_some(),
            self.projects.len(),
            threads,
        ) {
            FirstRun::Welcome => self.open_welcome(),
            FirstRun::AppAndComplete => self.complete_onboarding(),
            FirstRun::App => {}
        }
    }

    /// Opens Welcome (from startup or Settings), checking every agent afresh as T3 does.
    pub(crate) fn open_welcome(&mut self) {
        self.open_welcome_at(false);
    }

    /// Settings → Projects: Welcome with the project review open and the scan started (T3's
    /// `#projects:` hash).
    pub(crate) fn open_welcome_projects(&mut self) {
        self.open_welcome_at(true);
    }

    fn open_welcome_at(&mut self, review: bool) {
        self.close_settings();
        self.close_usage();
        self.welcome_end_terminal();
        self.welcome = Some(Box::default());
        self.welcome_projects_open(review);
        self.refresh_all_auth();
        self.check_providers(true);
    }

    fn complete_onboarding(&mut self) {
        self.try_complete_onboarding(|_, _| {});
    }

    /// Saves that setup is done, then tells `then` whether it was (on a failed save the settings
    /// are as the host has them).
    pub(crate) fn try_complete_onboarding(
        &mut self,
        then: impl FnOnce(&mut AppState, bool) + Send + 'static,
    ) {
        if self.settings.onboarding_completed_at.is_some() {
            then(self, true);
            return;
        }
        self.settings.onboarding_completed_at =
            Some(ochre_wire::thread_notify::iso(crate::view::now_millis()));
        self.save_settings_then(|state, saved| match saved {
            Ok(()) => then(state, true),
            Err(_) => {
                state.settings = state.client.settings();
                then(state, false);
            }
        });
    }

    pub(crate) fn welcome_toggle_more(&mut self) {
        let checked = group(self.welcome_agents());
        if let Some(page) = self.welcome.as_mut() {
            let now = page
                .more_open
                .unwrap_or(!checked.checking && checked.found.is_empty());
            page.more_open = Some(!now);
        }
    }

    /// The fold opens once the finished checks find nothing, since adding an agent is then the
    /// task; a first status can be wrong, so this waits for the checks, and later ones never
    /// close it. Returns whether it changed.
    pub(crate) fn welcome_latch(&mut self) -> bool {
        if self
            .welcome
            .as_ref()
            .is_none_or(|page| page.more_open.is_some())
        {
            return false;
        }
        let groups = group(self.welcome_agents());
        if !groups.checking && groups.found.is_empty() {
            if let Some(page) = self.welcome.as_mut() {
                page.more_open = Some(true);
            }
            return true;
        }
        false
    }

    /// Every built-in agent and every added ACP agent, with what the checks found so far.
    pub(crate) fn welcome_agents(&self) -> Vec<Agent> {
        let mut out = Vec::new();
        for kind in ProviderKind::SUPPORTED {
            let status = self.provider_status.get(&kind);
            let report = status.map(|s| Report {
                installed: s.installed,
                needs_sign_in: s.needs_sign_in,
                healthy: s.message.is_none()
                    && (s.version.is_some() || kind == ProviderKind::Antigravity),
            });
            out.push(Agent {
                target: Target::Builtin(kind),
                name: kind.label().to_owned(),
                state: agent_state(self.settings.provider(kind).enabled, report),
                message: status.and_then(|s| s.message.clone()),
            });
        }
        for agent in &self.settings.acp_agents {
            let status = self.acp_status.get(&agent.id);
            let report = status.map(|(ready, _, _)| Report {
                installed: true,
                needs_sign_in: false,
                healthy: *ready,
            });
            out.push(Agent {
                target: Target::Agent(agent.id.clone()),
                name: agent.label.clone(),
                // T3 lists an ACP agent that is not prepared as needing a look.
                state: agent_state(agent.enabled, report),
                message: status.and_then(|(_, _, error)| error.clone()),
            });
        }
        out
    }

    pub(crate) fn welcome_act(&mut self, target: &Target, action: Action, tx: &mut rune::Tx) {
        match action {
            Action::TurnOn => self.turn_on_agent(target),
            Action::Install => self.welcome_open_terminal(target, tx),
            Action::SignIn if signs_in_in_terminal(target) => {
                self.welcome_open_terminal(target, tx)
            }
            Action::SignIn => {
                self.start_sign_in(target);
                self.open_providers_settings();
            }
            Action::Details | Action::SetUp => self.open_providers_settings(),
        }
    }

    /// Settings → Providers, over Welcome; Back returns to it.
    fn open_providers_settings(&mut self) {
        self.open_settings();
        if let Some(index) = crate::settings_view::PAGES
            .iter()
            .position(|page| *page == "Providers")
        {
            self.settings_page = index;
        }
    }

    fn turn_on_agent(&mut self, target: &Target) {
        let name = match target {
            Target::Builtin(kind) => {
                let mut p = self.settings.provider(*kind);
                p.enabled = true;
                self.settings.providers.insert(*kind, p);
                kind.label().to_owned()
            }
            Target::Agent(id) => {
                let Some(agent) = self.settings.acp_agents.iter_mut().find(|a| &a.id == id) else {
                    return;
                };
                agent.enabled = true;
                agent.label.clone()
            }
        };
        let target = target.clone();
        self.save_settings_then(move |state, saved| {
            if let Err(error) = saved {
                state.toast(
                    t!("Could not turn on {agent}", agent = name),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
                state.settings = state.client.settings();
                return;
            }
            match &target {
                Target::Builtin(kind) => state.check_provider(*kind, true),
                Target::Agent(_) => state.check_acp_agents(),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, state: AgentState) -> Agent {
        Agent {
            target: Target::Agent(name.to_owned()),
            name: name.to_owned(),
            state,
            message: None,
        }
    }

    #[test]
    fn first_run_shows_welcome_only_for_a_fresh_uncompleted_workspace() {
        assert_eq!(first_run(false, 0, 0), FirstRun::Welcome);
        assert_eq!(first_run(false, 1, 0), FirstRun::AppAndComplete);
        assert_eq!(first_run(false, 0, 3), FirstRun::AppAndComplete);
        assert_eq!(first_run(true, 0, 0), FirstRun::App);
        assert_eq!(first_run(true, 2, 5), FirstRun::App);
    }

    #[test]
    fn state_follows_t3_order() {
        let ok = Report {
            installed: true,
            needs_sign_in: false,
            healthy: true,
        };
        assert_eq!(agent_state(false, Some(ok)), AgentState::Disabled);
        assert_eq!(agent_state(false, None), AgentState::Disabled);
        assert_eq!(agent_state(true, None), AgentState::Checking);
        let missing = Report {
            installed: false,
            ..ok
        };
        assert_eq!(agent_state(true, Some(missing)), AgentState::Install);
        let out = Report {
            needs_sign_in: true,
            ..ok
        };
        assert_eq!(agent_state(true, Some(out)), AgentState::SignIn);
        assert_eq!(agent_state(true, Some(ok)), AgentState::Ready);
        let sick = Report {
            healthy: false,
            ..ok
        };
        assert_eq!(agent_state(true, Some(sick)), AgentState::Attention);
    }

    #[test]
    fn grouping_sorts_found_by_state_then_name_and_keeps_checking_in_available() {
        let groups = group(vec![
            agent("Zed", AgentState::Ready),
            agent("beta", AgentState::Attention),
            agent("Alpha", AgentState::SignIn),
            agent("alpha2", AgentState::Ready),
            agent("Off", AgentState::Disabled),
            agent("Slow", AgentState::Checking),
            agent("Gone", AgentState::Install),
        ]);
        let names = |v: &[Agent]| v.iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&groups.found), ["alpha2", "Zed", "Alpha", "beta"]);
        assert_eq!(names(&groups.available), ["Gone", "Off", "Slow"]);
        assert!(groups.checking);
        assert_eq!(groups.ready_count, 2);
    }

    #[test]
    fn details_and_actions_follow_t3() {
        let mut a = agent("Kiro", AgentState::Install);
        assert_eq!(detail(&a, false).as_deref(), Some("Not installed"));
        assert_eq!(detail(&a, true).as_deref(), Some("Not installed"));
        a.target = Target::Builtin(ProviderKind::ClaudeCode);
        assert_eq!(detail(&a, false), None);
        a.state = AgentState::Attention;
        assert_eq!(detail(&a, false).as_deref(), Some("Needs attention"));
        a.message = Some("It timed out.".into());
        assert_eq!(detail(&a, false).as_deref(), Some("It timed out."));
        assert_eq!(detail(&a, true), None);
        a.state = AgentState::SignIn;
        assert_eq!(detail(&a, false).as_deref(), Some("Not authenticated"));
        a.state = AgentState::Disabled;
        assert_eq!(detail(&a, false).as_deref(), Some("Disabled"));
        a.state = AgentState::Ready;
        assert_eq!(detail(&a, false), None);
        let act = |name: &str, state| action(&agent(name, state));
        assert_eq!(act("Kiro", AgentState::Disabled), Some(Action::TurnOn));
        assert_eq!(act("Kiro", AgentState::SignIn), Some(Action::SignIn));
        assert_eq!(act("Kiro", AgentState::Attention), Some(Action::Details));
        assert_eq!(act("Kiro", AgentState::Install), Some(Action::SetUp));
        assert_eq!(act("Kiro", AgentState::Ready), None);
        assert_eq!(act("Kiro", AgentState::Checking), None);
        // Claude Code installs and signs in through a terminal.
        let claude = |state| Agent {
            target: Target::Builtin(ProviderKind::ClaudeCode),
            ..agent("Claude Code", state)
        };
        assert_eq!(action(&claude(AgentState::Install)), Some(Action::Install));
        assert_eq!(action(&claude(AgentState::SignIn)), Some(Action::SignIn));
        assert!(runs_in_terminal(
            &claude(AgentState::Install),
            Action::Install
        ));
        assert!(runs_in_terminal(
            &claude(AgentState::SignIn),
            Action::SignIn
        ));
        assert!(!runs_in_terminal(
            &claude(AgentState::Attention),
            Action::Details
        ));
        assert!(!runs_in_terminal(
            &agent("Kiro", AgentState::SignIn),
            Action::SignIn
        ));
    }

    #[test]
    fn start_label_follows_t3() {
        assert_eq!(start_label(false, 0, 0), "Start");
        assert_eq!(start_label(true, 0, 0), "Starting…");
        assert_eq!(start_label(true, 2, 1), "Importing…");
        assert_eq!(start_label(false, 1, 1), "Import 1 project and start");
        assert_eq!(start_label(false, 3, 3), "Import 3 projects and start");
        assert_eq!(start_label(false, 2, 0), "Import threads and start");
    }
}
