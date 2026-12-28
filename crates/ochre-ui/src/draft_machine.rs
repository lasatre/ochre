//! T3's "Run on" of a new thread (`BranchToolbarEnvironmentSelector`, `useDraftEnvironmentRouting`):
//! the draft moves to its project on another machine, with its words, its files and what the
//! person chose for it.
//!
//! Files belong to the host they were saved on, so they are copied first and the draft stays
//! where it is until all of them are there. Leaving the draft stops that; nothing has changed
//! then. A thread that was sent is never moved.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::channel;
use std::time::Duration;

use ochre_client::Client;
use ochre_core::{PermissionMode, ProjectId, ProviderKind};
use ochre_i18n::t;
use ochre_wire::models::{ModelInfo, ModelOption};
use ochre_wire::source_control::Cta;
use rune::{El, PopupItem, PopupMenu, Tx};
use rune_kit::Kit;

use crate::app::AppState;
use crate::attachments::{Pending, attachment};
use crate::composer::{Asked, DraftSetup, SendAs};
use crate::fanout::ModelPick;
use crate::machines::Place;
use crate::machines_ui::status;

/// How long the move waits to hear whether the draft's agent is installed there.
const ASK: f64 = 5.0;
/// How often a move that waits for something of the window looks again.
const LOOK: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Goal {
    Project(ProjectId),
    /// "No project", which that machine may still have to make.
    Scratch,
}

/// A draft on its way to another machine.
pub(crate) struct Moving {
    id: u64,
    /// Where the draft is. Another machine can have one with the same key.
    from: Place,
    to: Place,
    /// What that machine is called, also once it is removed.
    name: String,
    /// The draft, by its key on the machine it leaves.
    key: String,
    goal: Goal,
    /// What the files copied so far are called there.
    copied: HashMap<String, String>,
    working: bool,
    since: f64,
    /// Auto balance chose the machine.
    by_itself: bool,
}

struct Copied {
    files: HashMap<String, String>,
    project: ProjectId,
}

/// What the person chose for a draft, and what it showed.
pub(crate) struct Wanted {
    setup: DraftSetup,
    /// The model by name even where the draft says "the default", which differs by machine.
    slug: Option<String>,
    shown: String,
    model_chosen: bool,
    permission: Option<PermissionMode>,
    worktree: Option<bool>,
    from_origin: Option<bool>,
    base: Option<String>,
    multi: Vec<ModelPick>,
    /// It was checked that all of it is there.
    exact: bool,
}

/// The options of the model that is `here`, for the same model on another machine: what it starts
/// with there may differ, so that is spelled out. `None` when it cannot be set the same there.
fn options_there(
    here: &ModelInfo,
    there: &ModelInfo,
    chosen: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let start = |option: &ModelOption| {
        let start = option.choices.iter().find(|c| c.is_default);
        start.map(|c| c.id.clone())
    };
    let known = |id: &String| here.options.iter().any(|o| o.id == *id);
    if !chosen.keys().all(known) {
        return None;
    }
    let mut options = BTreeMap::new();
    for option in &here.options {
        let theirs = there.options.iter().find(|o| o.id == option.id);
        let value = match chosen.get(&option.id) {
            Some(value) => value.clone(),
            None => match start(option) {
                Some(value) if theirs.and_then(start).as_ref() != Some(&value) => value,
                _ => continue,
            },
        };
        let taken = theirs.is_some_and(|theirs| {
            theirs.choices.is_empty()
                || theirs.choices.iter().any(|c| c.id == value)
                || there.prompt_injected.contains(&value)
        });
        taken.then(|| options.insert(option.id.clone(), value))?;
    }
    Some(options)
}

/// Copies `files` from one host to another. Blocks for the transfers.
fn copy(from: &Client, to: &Client, files: &[Pending], goal: Goal) -> Result<Copied, String> {
    let mut names = HashMap::new();
    for file in files {
        let (sender, answer) = channel();
        let (client, name) = (from.clone(), file.file.clone());
        from.spawn(async move {
            let bytes = crate::media_cache::read(&client, &attachment(&name)).await;
            let source = match &bytes {
                Some(_) if name.ends_with(".png") => {
                    crate::snap_shot_ui::read_snap_source(&client, &name).await
                }
                _ => None,
            };
            let _ = sender.send(bytes.map(|(_, bytes)| (bytes, source)));
        });
        let (bytes, source) = answer.recv().ok().flatten().ok_or_else(|| {
            t!(
                "''{name}'' is empty or could not be read.",
                name = file.name.as_str()
            )
        })?;
        let saved = to
            .save_attachment(&file.name, &bytes, source.as_ref())
            .map_err(|e| crate::client_calls::engine_text(&e))?;
        names.insert(file.file.clone(), saved);
    }
    let project = match goal {
        Goal::Project(id) => id,
        Goal::Scratch => {
            to.call_sync::<ochre_wire::method::ScratchEnsure>(ochre_wire::Empty {})
                .map_err(|e| crate::client_calls::engine_text(&e))?
                .project_id
        }
    };
    Ok(Copied {
        files: names,
        project,
    })
}

/// `text` with its attachment links naming the copies.
fn renamed(text: &str, copies: &HashMap<String, String>) -> String {
    let mut out = text.to_owned();
    for link in ochre_wire::attachments::references(text).into_iter().rev() {
        if let Some(file) = copies.get(&link.file) {
            let there = Pending {
                file: file.clone(),
                name: link.label,
                size: 0,
            };
            out.replace_range(link.range, &there.link());
        }
    }
    out
}

/// The composer strip's machine: a choice for a new thread, a plain label once it runs.
pub(crate) fn chip(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.has_machines() || (state.thread.is_some() && state.place.is_none()) {
        return None;
    }
    let name = state.name_of(&state.place);
    let away = state.place.is_some() && !state.client.connection().is_connected();
    let balanced = state.balance_words();
    let words = match &state.machines_ui.moving {
        _ if state.send_waits() => t!("Sending\u{2026} Esc cancels"),
        Some(moving) => t!("Moving to {name}...", name = state.name_of(&moving.to)),
        None if balanced.is_some() => balanced.clone().unwrap_or_default(),
        None if away => format!("{name} \u{b7} {}", status(state, state, &name).words),
        None => name.clone(),
    };
    let icon = match balanced {
        Some(_) => &crate::icons::SCALE,
        None => state.icon_of(&state.place),
    };
    let chip =
        crate::branches::strip_control(kit, "composer-machine", words, icon).label(t!("Run on"));
    let runs_on = t!("Runs on {name}", name = name);
    if !state.may_choose_machine() {
        return Some(chip.focusable(false).help(runs_on));
    }
    let help = match state.shortcut_label("composer.host") {
        Some(keys) => format!("{runs_on} \u{b7} {keys}"),
        None => runs_on,
    };
    Some(
        chip.help(help)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                state.choose_machine(tx);
            }),
    )
}

impl AppState {
    /// A new thread that was not sent yet.
    pub(crate) fn may_choose_machine(&self) -> bool {
        self.has_machines()
            && self.selected.is_none()
            && self.thread.is_none()
            && self.draft_project.is_some()
            && !self.launching
    }

    /// The machines the draft can run on, under its chip. False when there is no choice.
    pub(crate) fn choose_machine(&mut self, tx: &mut Tx) -> bool {
        if !self.may_choose_machine() {
            return false;
        }
        let places = self.places();
        let mut menu = PopupMenu::new();
        let balances = self.balances();
        if self.may_balance() {
            let words = self.balance_words().unwrap_or_else(|| t!("Auto balance"));
            menu = menu.item(PopupItem::new("auto", words).checked(balances));
        }
        for (index, place) in places.iter().enumerate() {
            let id = format!("machine-{index}");
            let name = self.name_of(place);
            let Some(there) = self.at(place) else {
                continue;
            };
            menu = menu.item(if *place == self.place {
                PopupItem::new(id, name).checked(!balances)
            } else if !there.answers() {
                let about = status(self, there, &name).words;
                PopupItem::new(id, format!("{name} \u{b7} {about}")).enabled(false)
            } else if self.same_project_on(there).is_none() {
                PopupItem::new(id, format!("{name} \u{b7} {}", t!("Choose a project")))
            } else {
                PopupItem::new(id, name)
            });
        }
        if !self.add_targets().is_empty() {
            menu = menu.item(PopupItem::new("add-project", t!("Add to another machine")));
        }
        menu = menu
            .separator()
            .item(PopupItem::new("add", t!("Add environment")))
            .item(PopupItem::new("manage", t!("Manage environments")));
        self.show_menu(
            tx,
            menu,
            "composer-machine",
            move |state, picked, tx| match picked {
                Some("auto") => state.balance_draft(tx),
                Some("add-project") => state.open_add_to_machine(),
                Some("add") => state.open_pairing(None, tx),
                Some("manage") => state.manage_machines(),
                Some(id) => {
                    let index = id.strip_prefix("machine-").and_then(|n| n.parse().ok());
                    if let Some(place) = index.and_then(|n: usize| places.get(n)) {
                        state.run_draft_on(place, tx);
                    }
                }
                None => {}
            },
        );
        true
    }

    /// Whether its machine can take something now.
    pub(crate) fn answers(&self) -> bool {
        self.client.connection().is_connected()
    }

    fn run_draft_on(&mut self, place: &Place, tx: &mut Tx) {
        tx.focus("composer", false);
        self.placed_by_hand(place);
        if *place == self.place {
            self.machines_ui.moving = None;
            return;
        }
        let goal = self.at(place).map(|there| self.same_project_on(there));
        match goal {
            Some(Some(goal)) => self.start_move(place, goal, false, tx),
            Some(None) => {
                self.open_palette_view(crate::palette::View::DraftProject, tx);
                let name = self.name_of(place);
                self.palette_query.replace_text(&name);
            }
            None => {}
        }
    }

    pub(crate) fn has_project_on(&self, there: &AppState) -> bool {
        self.same_project_on(there).is_some()
    }

    /// The draft's project on another machine: the same repository, its same folder first. Where
    /// one of the hosts does not say, the only one there of the same name.
    pub(crate) fn same_project_on(&self, there: &AppState) -> Option<Goal> {
        let id = self.draft_project.as_ref()?;
        if self.is_scratch(id) {
            return there.scratch.available.then_some(Goal::Scratch);
        }
        let name = &self.projects.iter().find(|p| p.id == *id)?.name;
        let theirs = crate::projects::pickable(there);
        let mine = self.repository_of(id);
        if let Some(mine) = &mine {
            let key = self.group_key(self, id);
            let same: Vec<_> = theirs
                .iter()
                .filter(|p| self.group_key(there, &p.id) == key)
                .filter_map(|p| Some((&p.id, there.repository_of(&p.id)?.path)))
                .collect();
            let best = same
                .iter()
                .find(|(_, path)| path.eq_ignore_ascii_case(&mine.path))
                .or_else(|| same.iter().find(|(_, path)| path.is_empty()))
                .or(same.first());
            if let Some((id, _)) = best {
                return Some(Goal::Project((*id).clone()));
            }
        }
        let mut same = theirs.into_iter().filter(|p| {
            p.name.eq_ignore_ascii_case(name)
                && (mine.is_none() || there.repository_of(&p.id).is_none())
        });
        let first = same.next()?.id.clone();
        same.next().is_none().then_some(Goal::Project(first))
    }

    /// Moves the draft to a project of the machine at `place`, which may be this one.
    pub(crate) fn move_draft_on(&mut self, place: &Place, project: ProjectId, tx: &mut Tx) {
        self.placed_by_hand(place);
        if *place == self.place {
            self.machines_ui.moving = None;
            self.move_draft_to_project(project);
            return self.keep_draft_here();
        }
        self.start_move(place, Goal::Project(project), false, tx);
    }

    /// A move that is under way is replaced by the new one.
    pub(crate) fn start_move(&mut self, place: &Place, goal: Goal, by_itself: bool, tx: &mut Tx) {
        let Some(key) = self.draft_key().filter(|_| self.may_choose_machine()) else {
            return;
        };
        if self.draft_has_secret() {
            return self.secret_stays();
        }
        let name = self.name_of(place);
        let kind = self.draft_provider;
        let clock = self.clock;
        let Some(there) = self.at_mut(place) else {
            return;
        };
        there.check_provider(kind, false);
        self.machines_ui.moves += 1;
        self.machines_ui.moving = Some(Moving {
            id: self.machines_ui.moves,
            from: self.place.clone(),
            to: place.clone(),
            name,
            key,
            goal,
            copied: HashMap::new(),
            working: false,
            since: clock,
            by_itself,
        });
        self.move_tick(tx);
    }

    fn draft_has_secret(&self) -> bool {
        let words = crate::commands::serialize(&self.main_composer.edit);
        !crate::pasted_secret::references(&words).is_empty()
    }

    fn secret_stays(&mut self) {
        let here = self.name_of(&self.place);
        self.not_moved(t!(
            "This draft uses a secret that is saved on {name}.",
            name = here
        ));
    }

    fn not_moved(&mut self, why: String) {
        self.machines_ui.moving = None;
        self.toast(t!("Could not switch machine"), Some(why), true, Cta::None);
    }

    /// Holds Send back while the draft is on its way; true when it did.
    pub(crate) fn move_blocks_send(&mut self, how: SendAs) -> bool {
        // One that was sent there by hand arrives first.
        let by_hand = self
            .machines_ui
            .moving
            .as_ref()
            .is_some_and(|m| !m.by_itself);
        if !by_hand && how.asked == Asked::Nothing && self.balance_blocks_send(how) {
            return true;
        }
        let Some(moving) = &self.machines_ui.moving else {
            return self.base_blocks_send();
        };
        let name = self.name_of(&moving.to);
        self.toast(
            t!("Moving to {name}...", name = name),
            Some(t!("Send the message once its files are there.")),
            false,
            Cta::None,
        );
        true
    }

    /// The branch the draft came here with is not looked up yet.
    fn base_blocks_send(&mut self) -> bool {
        let wanted = self.extra.wanted_base.as_ref().map(|(project, _)| project);
        let waits = wanted.is_some()
            && wanted == self.draft_project.as_ref()
            && (self.draft_worktree || self.multi_models().is_some());
        if waits {
            let why = Some(t!("Loading refs..."));
            self.toast(t!("Message not sent"), why, false, Cta::None);
        }
        waits
    }

    /// Takes the move a step further. True when the window has to be drawn.
    pub(crate) fn move_tick(&mut self, tx: &mut Tx) -> bool {
        let Some(moving) = &self.machines_ui.moving else {
            return false;
        };
        if self.place != moving.from
            || self.draft_key().as_ref() != Some(&moving.key)
            || !self.may_choose_machine()
        {
            self.machines_ui.moving = None;
            return true;
        }
        if moving.working {
            return false;
        }
        let to = moving.to.clone();
        let Some(there) = self.at(&to).filter(|there| there.answers()) else {
            let name = moving.name.clone();
            self.not_moved(t!("{name} is offline", name = name));
            return true;
        };
        let asking = !there.provider_status.contains_key(&self.draft_provider)
            && self.clock < moving.since + ASK;
        let composer = &self.main_composer;
        if asking
            || there.launching
            || composer.saves_for(&moving.key)
            || composer.reading_skill
            || self.keys.saves_for(&moving.key)
            || self.voice.owns(&crate::voice_ui::Target::Composer(None))
        {
            tx.wake_after(LOOK);
            return false;
        }
        // One that was saved since the move began.
        if self.draft_has_secret() {
            self.secret_stays();
            return true;
        }
        if moving.by_itself && !self.balance_lets_go(&to) {
            self.machines_ui.moving = None;
            return true;
        }
        let (Some(moving), Some(there)) = (&self.machines_ui.moving, self.at(&to)) else {
            return true;
        };
        let missing: Vec<Pending> = self
            .main_composer
            .pending
            .iter()
            .filter(|p| !moving.copied.contains_key(&p.file))
            .cloned()
            .collect();
        if let (true, Goal::Project(project)) = (missing.is_empty(), &moving.goal) {
            // A project that was just made is told of in a message of its own.
            let known = there.projects.iter().any(|p| p.id == *project);
            if !known && !self.in_scratch() && self.clock < moving.since + ASK {
                tx.wake_after(LOOK);
                return false;
            }
            let project = project.clone();
            self.finish_move(&project, tx);
            return true;
        }
        let (id, goal) = (moving.id, moving.goal.clone());
        let (from, to) = (self.client.clone(), there.client.clone());
        self.off_thread(
            move || copy(&from, &to, &missing, goal),
            move |state, result, tx| state.copied(id, result, tx),
        );
        if let Some(moving) = &mut self.machines_ui.moving {
            moving.working = true;
        }
        true
    }

    fn copied(&mut self, id: u64, result: Result<Copied, String>, tx: &mut Tx) {
        let Some(moving) = self.machines_ui.moving.as_mut().filter(|m| m.id == id) else {
            return;
        };
        match result {
            Ok(copied) => {
                moving.working = false;
                moving.copied.extend(copied.files);
                moving.goal = Goal::Project(copied.project);
                self.move_tick(tx);
            }
            Err(why) => self.not_moved(why),
        }
    }

    /// Everything is there: the draft opens on the other machine and is gone from this one.
    fn finish_move(&mut self, project: &ProjectId, tx: &mut Tx) {
        let Some(moving) = self.machines_ui.moving.take() else {
            return;
        };
        let text = renamed(&self.main_composer.draft_text(), &moving.copied);
        let edit = &self.main_composer.edit;
        let (words, anchor, focus) = (edit.text.clone(), edit.anchor, edit.focus);
        let wanted = if moving.by_itself {
            self.at(&moving.to).and_then(|there| self.exactly(there))
        } else {
            Some(self.wanted())
        };
        let Some(wanted) = wanted else {
            return;
        };
        let from = self.place.clone();
        // One that was just made is not in the list yet.
        let scratch = self.in_scratch();
        let Some(there) = self.at_mut(&moving.to) else {
            return;
        };
        if scratch {
            there.scratch.id = Some(project.clone());
        } else if !there.projects.iter().any(|p| p.id == *project) {
            return self.not_moved(t!("This project is no longer available."));
        }
        there.unopened = false;
        if !self.bring_forward(&moving.to, tx) {
            return;
        }
        self.new_thread(project.clone());
        let keys = self
            .at_mut(&from)
            .map(|left| left.let_go_of_draft(&moving.key))
            .unwrap_or_default();
        if let Some(key) = self.draft_key() {
            self.keys.put(key, keys);
        }
        self.take_choices(wanted, project);
        if !text.trim().is_empty() {
            let before = crate::commands::serialize(&self.main_composer.edit);
            self.main_composer.fill_words_of(&text, &before);
            self.composer_changed();
        }
        // Someone may be typing in the middle of it.
        let edit = &mut self.main_composer.edit;
        if edit.text == words {
            (edit.anchor, edit.focus) = (anchor, focus);
        }
        self.draft_arrived(&from, &moving.key, moving.by_itself);
    }

    fn let_go_of_draft(&mut self, key: &str) -> crate::pasted_keys::Kept {
        self.main_composer.fill("");
        self.main_composer.multi = None;
        self.memory.set_draft(key, "");
        self.keys.take(key)
    }

    fn wanted(&self) -> Wanted {
        let setup = self.draft_setup();
        let began = &self.extra.draft_began;
        let changed = |changed: bool, value| changed.then_some(value);
        Wanted {
            slug: setup
                .model
                .clone()
                .or_else(|| crate::model_picker::current_model(self).map(|m| m.slug)),
            shown: self.model_shown(),
            model_chosen: (
                setup.provider,
                &setup.instance,
                &setup.model,
                &setup.options,
            ) != (
                began.provider,
                &began.instance,
                &began.model,
                &began.options,
            ),
            permission: setup
                .permission
                .filter(|_| setup.permission != began.permission),
            worktree: changed(setup.worktree != began.worktree, setup.worktree),
            from_origin: changed(setup.from_origin != began.from_origin, setup.from_origin),
            base: self.draft_base.clone(),
            multi: self.main_composer.multi.clone().unwrap_or_default(),
            exact: false,
            setup,
        }
    }

    /// All that the draft shows, for a move nobody chose; `None` when `there` lacks some of it.
    pub(crate) fn exactly(&self, there: &AppState) -> Option<Wanted> {
        let mut wanted = self.wanted();
        let fit = |kind, instance: Option<&str>, slug: Option<&str>, options: &BTreeMap<_, _>| {
            there.offers(kind, instance, slug).then_some(())?;
            let of = |state: &AppState| {
                let models = state.client.models_for(kind, instance);
                let own = |m: &&ModelInfo| slug.map_or(m.default, |slug| m.slug == slug);
                models.iter().find(own).cloned().unwrap_or_default()
            };
            options_there(&of(self), &of(there), options)
        };
        let setup = &mut wanted.setup;
        setup.options = fit(
            self.draft_provider,
            setup.instance.as_deref(),
            wanted.slug.as_deref(),
            &setup.options,
        )?;
        for pick in &mut wanted.multi {
            let (instance, slug) = (pick.instance.as_deref(), Some(pick.slug.as_str()));
            pick.options = fit(pick.kind, instance, slug, &pick.options)?;
        }
        wanted.exact = true;
        wanted.model_chosen = true;
        wanted.permission = setup.permission;
        wanted.worktree = Some(setup.worktree);
        wanted.from_origin = Some(setup.from_origin);
        // Before Send the other machine's own default will do, as it is seen first.
        if self.send_waits() && (setup.worktree || self.multi_models().is_some()) {
            wanted.base = self.draft_base_ref();
        }
        Some(wanted)
    }

    /// The draft's model as its picker shows it.
    fn model_shown(&self) -> String {
        crate::model_picker::current_model(self)
            .map(|m| m.name)
            .or_else(|| self.picker_model_value())
            .unwrap_or_else(|| self.draft_provider.label().to_owned())
    }

    pub(crate) fn offers(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        slug: Option<&str>,
    ) -> bool {
        let pick = ModelPick {
            kind,
            instance: instance.map(str::to_owned),
            slug: slug.unwrap_or_default().to_owned(),
            options: BTreeMap::new(),
        };
        let signed_out = |s: &ochre_wire::providers::ProviderStatus| s.needs_sign_in;
        self.pick_usable(&pick)
            && !self.provider_status.get(&kind).is_some_and(signed_out)
            && slug.is_none_or(|slug| {
                let models = self.client.models_for(kind, instance);
                models.iter().any(|m| m.slug == slug)
            })
    }

    /// Gives this machine's fresh draft what was chosen for it on another. What is not there
    /// falls back to what new threads here start with, and the person is told.
    fn take_choices(&mut self, wanted: Wanted, project: &ProjectId) {
        let setup = wanted.setup;
        let mut missing = None;
        if let Some(kind) = setup.provider.filter(|_| wanted.model_chosen) {
            let instance = setup.instance.as_deref();
            if self.offers(kind, instance, wanted.slug.as_deref()) {
                self.set_draft_provider(kind);
                self.draft_provider_instance = setup.instance.clone();
                self.pick_model(None);
                let own = crate::model_picker::current_model(self).map(|m| m.slug);
                if setup.model.is_some() || own != wanted.slug {
                    self.pick_model(wanted.slug.clone());
                }
                let slug = self.picker_model_value();
                let options =
                    crate::view::model_options_for(&self.client, kind, instance, slug.as_deref());
                self.main_composer.picker.options = setup
                    .options
                    .into_iter()
                    .filter(|(id, _)| options.iter().any(|o| o.id == *id))
                    .collect();
            } else {
                missing = Some(wanted.shown.clone());
            }
        }
        let (there, gone): (Vec<_>, Vec<_>) = wanted
            .multi
            .into_iter()
            .partition(|p| self.offers(p.kind, p.instance.as_deref(), Some(&p.slug)));
        if let Some(pick) = gone.first() {
            missing = Some(pick.slug.clone());
        }
        self.main_composer.multi = (there.len() > 1).then_some(there);

        let offered = ochre_wire::providers::capabilities(self.draft_provider).permission_modes;
        if let Some(mode) = wanted
            .permission
            .filter(|mode| wanted.exact || offered.contains(mode))
        {
            self.set_permission_mode(mode);
        }
        if let Some(worktree) = wanted.worktree {
            self.draft_worktree = worktree;
        }
        if let Some(from_origin) = wanted.from_origin {
            self.draft_start_from_origin = from_origin;
        }
        self.extra.wanted_base = wanted.base.map(|base| (project.clone(), base));

        let name = self.name_of(&self.place);
        let now = self.model_shown();
        if let Some(model) = missing {
            self.toast(
                t!(
                    "{model} is not available on {name}",
                    model = model,
                    name = name
                ),
                Some(t!("The new thread will use {model}.", model = now)),
                false,
                Cta::None,
            );
        } else if now != wanted.shown {
            self.toast(
                t!(
                    "New threads on {name} use {model}",
                    name = name,
                    model = now
                ),
                None,
                false,
                Cta::None,
            );
        }
    }
}

#[cfg(test)]
#[path = "draft_machine_tests.rs"]
pub(crate) mod tests;
