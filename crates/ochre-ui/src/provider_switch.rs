//! Switching a thread's provider from the composer's model picker, after T3.
//!
//! A cross-provider pick only stores the composer's selection; the thread switches with the next
//! message sent (the engine's `send_to`), which carries the conversation so far. The timeline
//! shows the switch coming ("Context handoff pending"), the handoff it became ("Context
//! handoff"), and a same-provider model or effort change ("{model} {effort} → …").

use std::collections::{HashMap, HashSet};

use ochre_core::handoff::HandoffEndpoint;
use ochre_core::{ProviderKind, ProviderSelection, Turn, TurnId};
use ochre_i18n::{Msg, msg, t};
use ochre_wire::ThreadView;
use rune::{El, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// T3's `getStartedThreadModelChangeBlockReason` title and description.
pub(crate) const LOCK_TITLE: Msg = msg!("Start a new chat to switch providers");
pub(crate) const LOCK_REASON: Msg =
    msg!("This thread does not support switching providers after it has started.");
/// T3's `ProviderModelPicker` reason while the picker is disabled.
pub(crate) const PICKER_DISABLED: Msg = msg!("Model picker is disabled");

/// The rail tab's tooltip on a provider the thread cannot switch to.
pub(crate) fn tab_tooltip(label: &str) -> String {
    t!(
        "{provider} is unavailable in this thread. Start a new thread to switch providers.",
        provider = label
    )
}

/// T3's `makeModelDisabledReason` text for a model of a provider the thread cannot switch to.
pub(crate) fn model_reason() -> String {
    t!(
        "{reason} Start a new thread to use this model.",
        reason = LOCK_REASON.text()
    )
}

/// What decides whether a started thread can change provider (T3's
/// `threadSupportsProviderHandoff`): every Ochre provider takes a handoff, but the engine refuses
/// while a turn runs, and a provider's subagent keeps the provider it started with. A side chat
/// switches like any thread.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    pub(crate) subagent: bool,
    pub(crate) running: bool,
}

impl Facts {
    pub(crate) fn supports_handoff(self) -> bool {
        !(self.subagent || self.running)
    }
}

/// The provider and model the composer holds for an open thread, when it names another provider
/// than the thread's: the next message switches the thread to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProviderPick {
    pub(crate) kind: ProviderKind,
    pub(crate) instance: Option<String>,
    /// The model picked on it (`None` is the provider's default).
    pub(crate) model: Option<String>,
}

/// A provider as the thread runs it: the added ACP agent only counts for ACP.
fn same(a: (ProviderKind, Option<&str>), b: (ProviderKind, Option<&str>)) -> bool {
    a == b
}

/// Whether a thread running on `from` may take a message on `to`.
pub(crate) fn may_switch(
    facts: Facts,
    from: (ProviderKind, Option<&str>),
    to: (ProviderKind, Option<&str>),
) -> bool {
    same(from, to) || facts.supports_handoff()
}

/// What a selection looks like in a divider.
pub(crate) struct SelectionFacts {
    /// The model's slug, the default's when none was picked.
    pub(crate) model: String,
    pub(crate) name: String,
    /// The reasoning level: its value, and the label shown.
    pub(crate) effort: Option<(String, String)>,
}

/// T3's `ModelSwitchRow` text: what changed between two selections of one provider, or `None`
/// when neither the model nor its effort did.
pub(crate) fn model_switch_label(
    from: &ProviderSelection,
    to: &ProviderSelection,
    facts: &impl Fn(&ProviderSelection) -> SelectionFacts,
) -> Option<String> {
    if from == to || (from.provider, &from.instance) != (to.provider, &to.instance) {
        return None;
    }
    let (before, after) = (facts(from), facts(to));
    // A conversation from before threads were given a default model: what it ran on is unknown.
    let unknown = |s: &ProviderSelection, f: &SelectionFacts| {
        s.provider == ProviderKind::ClaudeCode && s.model.is_none() && f.model.is_empty()
    };
    let model_changed = before.model != after.model && !unknown(from, &before);
    let effort = match (&before.effort, &after.effort) {
        (Some(a), Some(b)) if a.0 != b.0 => Some((a.1.clone(), b.1.clone())),
        _ => None,
    };
    if !model_changed && effort.is_none() {
        return None;
    }
    let describe = |facts: &SelectionFacts, effort: Option<&String>| {
        [model_changed.then(|| facts.name.clone()), effort.cloned()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    };
    Some(format!(
        "{} \u{2192} {}",
        describe(&before, effort.as_ref().map(|e| &e.0)),
        describe(&after, effort.as_ref().map(|e| &e.1)),
    ))
}

/// The divider each message that changed model or effort gets, by turn. A turn that carries a
/// handoff shows that instead; the turn before it is what the change is measured from.
pub(crate) fn model_switches(
    turns: &[Turn],
    handed_off: &HashSet<TurnId>,
    facts: &impl Fn(&ProviderSelection) -> SelectionFacts,
) -> HashMap<TurnId, String> {
    let mut shown: Vec<&Turn> = turns
        .iter()
        .filter(|t| !t.waiting && t.idle_compaction.is_none() && t.selection.is_some())
        .collect();
    shown.sort_by_key(|t| (t.created_at, t.id.clone()));
    let mut out = HashMap::new();
    for pair in shown.windows(2) {
        let (before, turn) = (pair[0], pair[1]);
        if handed_off.contains(&turn.id) {
            continue;
        }
        if let (Some(a), Some(b)) = (&before.selection, &turn.selection)
            && let Some(label) = model_switch_label(a, b, facts)
        {
            out.insert(turn.id.clone(), label);
        }
    }
    out
}

/// T3's `resolvePendingHandoff`: the endpoints of the handoff the next message will carry, when
/// the thread has something to hand off and the composer's provider is not where the last turn
/// ran.
pub(crate) fn pending_handoff(
    turns: &[Turn],
    has_items: bool,
    thread: &ProviderPick,
    to: &ProviderPick,
) -> Option<(HandoffEndpoint, HandoffEndpoint)> {
    // A thread with an empty timeline has nothing to hand off.
    if !has_items {
        return None;
    }
    let last = turns
        .iter()
        .filter(|turn| !turn.waiting && turn.started_at.is_some())
        .max_by_key(|turn| (turn.created_at, turn.id.clone()))?;
    let from = match &last.selection {
        Some(s) => HandoffEndpoint {
            provider: s.provider,
            instance: s.instance.clone(),
            model: s.model.clone(),
        },
        None => HandoffEndpoint {
            provider: last.provider.unwrap_or(thread.kind),
            instance: if last.provider.is_some() {
                last.provider_instance.clone()
            } else {
                thread.instance.clone()
            },
            model: thread.model.clone(),
        },
    };
    if (from.provider, from.instance.as_deref()) == (to.kind, to.instance.as_deref()) {
        return None;
    }
    Some((
        from,
        HandoffEndpoint {
            provider: to.kind,
            instance: to.instance.clone(),
            model: to.model.clone(),
        },
    ))
}

impl AppState {
    /// The provider the subject thread runs on now (not the composer's pick).
    pub(crate) fn thread_provider(&self) -> Option<(ProviderKind, Option<String>)> {
        self.view().map(|t| {
            (
                t.summary.thread.provider,
                t.summary.thread.provider_instance.clone(),
            )
        })
    }

    fn switch_facts(&self) -> Option<Facts> {
        let t = &self.view()?.summary.thread;
        Some(Facts {
            subagent: t.provider_subagent.is_some(),
            running: self.is_running(),
        })
    }

    /// Whether the subject thread cannot move to this provider. A new thread's draft can use
    /// any.
    pub(crate) fn provider_locked(&self, kind: ProviderKind, instance: Option<&str>) -> bool {
        let (Some(facts), Some((mine, mine_instance))) =
            (self.switch_facts(), self.thread_provider())
        else {
            return false;
        };
        !may_switch(facts, (mine, mine_instance.as_deref()), (kind, instance))
    }

    /// What the composer sends the thread's next message to, when that is another provider.
    pub(crate) fn provider_pick(&self) -> Option<&ProviderPick> {
        self.cs().picker.provider_pick.as_ref()
    }

    /// The selection the next message goes with, when it moves the thread to another provider.
    pub(crate) fn provider_selection(&self) -> Option<ProviderSelection> {
        let pick = self.provider_pick()?;
        Some(ProviderSelection {
            provider: pick.kind,
            instance: pick.instance.clone(),
            model: self.picker_model_value(),
            model_options: self.cs().picker.options.clone(),
        })
    }

    /// Drops a pick the thread has caught up with (the message that switched it was sent, or
    /// someone switched it from elsewhere).
    pub(crate) fn settle_provider_picks(&mut self) {
        let Some(thread) = self.thread_provider() else {
            return;
        };
        let main = &mut self.main_composer.picker;
        if main
            .provider_pick
            .as_ref()
            .is_some_and(|p| (p.kind, p.instance.clone()) == thread)
        {
            main.provider_pick = None;
        }
    }

    /// The pending handoff of the main thread's composer, for the timeline's end.
    pub(crate) fn pending_handoff_of(
        &self,
        thread: &ThreadView,
    ) -> Option<(HandoffEndpoint, HandoffEndpoint)> {
        if self.selected.as_ref() != Some(&thread.summary.thread.id) {
            return None;
        }
        let t = &thread.summary.thread;
        let mine = ProviderPick {
            kind: t.provider,
            instance: t.provider_instance.clone(),
            model: t.model.clone(),
        };
        let (kind, instance) = match &self.main_composer.picker.provider_pick {
            Some(pick) => (pick.kind, pick.instance.clone()),
            None => (mine.kind, mine.instance.clone()),
        };
        let model =
            Some(self.main_composer.picker.model.text.trim().to_owned()).filter(|m| !m.is_empty());
        let to = ProviderPick {
            kind,
            instance,
            model,
        };
        pending_handoff(&thread.turns, !thread.items.is_empty(), &mine, &to)
    }

    /// A Claude conversation without a model runs on whatever Claude Code picked, unless the
    /// host's environment names it.
    fn default_unknown(&self, provider: ProviderKind) -> bool {
        provider == ProviderKind::ClaudeCode && !self.client.default_model_from_env(provider)
    }

    /// Whether nobody knows yet which model the composer's thread runs on: its conversation is
    /// from before threads were given a default model, and Claude Code says with its next answer.
    pub(crate) fn model_unknown(&self) -> bool {
        self.provider_pick().is_none()
            && self.view().is_some_and(|t| {
                let thread = &t.summary.thread;
                thread.model.is_none()
                    && thread.provider_session_id.is_some()
                    && self.default_unknown(thread.provider)
            })
    }

    /// The facts a divider shows of a selection, from the model catalog.
    pub(crate) fn selection_facts(&self, selection: &ProviderSelection) -> SelectionFacts {
        let models = self
            .client
            .models_for(selection.provider, selection.instance.as_deref());
        let model = match &selection.model {
            Some(slug) => models.into_iter().find(|m| &m.slug == slug),
            None if self.default_unknown(selection.provider) => None,
            None => models.into_iter().find(|m| m.default),
        };
        let slug = model
            .as_ref()
            .map(|m| m.slug.clone())
            .or_else(|| selection.model.clone())
            .unwrap_or_default();
        let name = match &model {
            Some(m) if !m.slug.is_empty() => crate::model_picker::short_name(&m.name).to_owned(),
            _ => slug.clone(),
        };
        let effort = match crate::model_picker::reasoning(&model) {
            Some(option) => {
                let value = selection
                    .model_options
                    .get(&option.id)
                    .cloned()
                    .or_else(|| {
                        option
                            .choices
                            .iter()
                            .find(|c| c.is_default)
                            .map(|c| c.id.clone())
                    });
                value.map(|value| {
                    let label = option
                        .choices
                        .iter()
                        .find(|c| c.id == value)
                        .map_or_else(|| value.clone(), |c| c.label.clone());
                    (value, label)
                })
            }
            None if model.is_none() => ["effort", "thinking"]
                .iter()
                .find_map(|id| selection.model_options.get(*id))
                .map(|v| (v.clone(), v.clone())),
            None => None,
        };
        SelectionFacts {
            model: slug,
            name,
            effort,
        }
    }

    /// A provider and model as a divider names them: the model's short name, else the provider's.
    fn endpoint_name(&self, endpoint: &HandoffEndpoint) -> String {
        let pick = crate::fanout::ModelPick {
            kind: endpoint.provider,
            instance: endpoint.instance.clone(),
            slug: endpoint.model.clone().unwrap_or_default(),
            options: Default::default(),
        };
        self.pick_names(&pick).0
    }
}

/// T3's `HandoffEndpoint`: the provider's mark and the model's name in the provider's colour.
fn endpoint(state: &AppState, endpoint: &HandoffEndpoint, kit: &Kit) -> El {
    let (icon, tint) = crate::model_picker::provider_icon(endpoint.provider);
    let label = state.endpoint_name(endpoint);
    row()
        .gap(6.0)
        .center_y()
        .child(match (endpoint.provider, endpoint.instance.as_deref()) {
            (ProviderKind::Acp, Some(_)) => crate::model_picker::monogram(&label, kit),
            _ => glyph(icon, 14.0, tint),
        })
        .child(text(label).font(kit.ty.small_medium).color(tint).truncate())
}

/// T3's `HandoffRow`: the "Context handoff" divider with its endpoints, `pending` for the one the
/// next message will carry, red when `failed`.
pub(crate) fn handoff_row(
    state: &AppState,
    key: String,
    from: Option<&HandoffEndpoint>,
    to: &HandoffEndpoint,
    pending: bool,
    failed: bool,
    kit: &Kit,
) -> El {
    let tone = if failed {
        kit.c.danger.fg
    } else {
        kit.c.text_muted
    };
    let rule = || {
        el().grow(1.0)
            .h(1.0)
            .fill(kit.c.border_base.alpha(0.7 * kit.c.border_base.a))
    };
    row()
        .key(key)
        .role("separator")
        .w_full()
        .py(4.0)
        .gap(12.0)
        .center_y()
        .child(rule())
        .child(
            row()
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(glyph(&icons::ARROW_RIGHT_LEFT, 12.0, tone))
                        .child(
                            text(if pending {
                                t!("Context handoff pending")
                            } else {
                                t!("Context handoff")
                            })
                            .font(kit.ty.small_medium)
                            .color(tone),
                        ),
                )
                .child({
                    let ends = row().shrink().min_w(0.0).gap(6.0).center_y().opacity(0.8);
                    // History carried in from outside the thread has no side it left.
                    let ends = match from {
                        Some(from) => ends.child(endpoint(state, from, kit)).child(glyph(
                            &icons::ARROW_RIGHT,
                            12.0,
                            tone,
                        )),
                        None => ends,
                    };
                    ends.child(endpoint(state, to, kit))
                }),
        )
        .child(rule())
}

/// T3's `ModelSwitchRow`: a plain divider with what changed.
pub(crate) fn model_switch_row(key: String, label: String, kit: &Kit) -> El {
    let rule = || {
        el().grow(1.0)
            .h(1.0)
            .fill(kit.c.border_base.alpha(0.7 * kit.c.border_base.a))
    };
    row()
        .key(key)
        .role("separator")
        .w_full()
        .py(4.0)
        .gap(12.0)
        .center_y()
        .child(rule())
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(rule())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use ochre_core::TurnStatus;
    use std::collections::BTreeMap;

    fn selection(model: &str, effort: Option<&str>) -> ProviderSelection {
        ProviderSelection {
            provider: ProviderKind::ClaudeCode,
            instance: None,
            model: Some(model.into()),
            model_options: effort
                .map(|e| BTreeMap::from([("effort".to_owned(), e.to_owned())]))
                .unwrap_or_default(),
        }
    }

    fn facts(s: &ProviderSelection) -> SelectionFacts {
        let slug = s.model.clone().unwrap_or_default();
        SelectionFacts {
            name: match slug.as_str() {
                "opus" => "Opus 5.5".into(),
                "sonnet" => "Sonnet 5.5".into(),
                other => other.into(),
            },
            model: slug,
            effort: s.model_options.get("effort").map(|e| {
                (
                    e.clone(),
                    match e.as_str() {
                        "xhigh" => "Extra High".to_owned(),
                        other => other[..1].to_uppercase() + &other[1..],
                    },
                )
            }),
        }
    }

    #[test]
    fn a_running_thread_keeps_its_provider() {
        let claude = (ProviderKind::ClaudeCode, None);
        let opencode = (ProviderKind::OpenCode, None);
        assert!(may_switch(Facts::default(), claude, opencode));
        assert!(!may_switch(
            Facts {
                running: true,
                ..Facts::default()
            },
            claude,
            opencode
        ));
        // The thread's own provider is never locked out of.
        assert!(may_switch(
            Facts {
                running: true,
                ..Facts::default()
            },
            claude,
            claude
        ));
        let facts = Facts {
            subagent: true,
            ..Facts::default()
        };
        assert!(!facts.supports_handoff());
        assert!(!may_switch(facts, claude, opencode));
        assert!(Facts::default().supports_handoff(), "a side chat switches");
    }

    #[test]
    fn locked_copy_is_t3s() {
        assert_eq!(
            tab_tooltip("OpenCode"),
            "OpenCode is unavailable in this thread. Start a new thread to switch providers."
        );
        assert_eq!(
            model_reason(),
            "This thread does not support switching providers after it has started. Start a new thread to use this model."
        );
        assert_eq!(LOCK_TITLE.text(), "Start a new chat to switch providers");
    }

    #[test]
    fn a_model_change_names_both_models() {
        let label =
            model_switch_label(&selection("opus", None), &selection("sonnet", None), &facts);
        assert_eq!(label.as_deref(), Some("Opus 5.5 \u{2192} Sonnet 5.5"));
    }

    #[test]
    fn an_effort_change_shows_only_the_effort() {
        let label = model_switch_label(
            &selection("opus", Some("high")),
            &selection("opus", Some("xhigh")),
            &facts,
        );
        assert_eq!(label.as_deref(), Some("High \u{2192} Extra High"));
    }

    #[test]
    fn a_conversation_whose_model_was_unknown_did_not_change_it() {
        let mut before = selection("opus", None);
        before.model = None;
        let after = selection("sonnet", None);
        assert_eq!(model_switch_label(&before, &after, &facts), None);
        assert!(model_switch_label(&after, &selection("opus", None), &facts).is_some());
    }

    #[test]
    fn the_picker_follows_the_threads_model_unless_it_holds_another() {
        let mut picker = crate::composer::Picker::default();
        picker.follow_model(None, Some("opus"));
        assert_eq!(picker.model.text, "opus");
        picker.model.replace_text("haiku");
        picker.follow_model(Some("opus"), Some("sonnet"));
        assert_eq!(picker.model.text, "haiku");
    }

    #[test]
    fn both_changing_shows_model_and_effort() {
        let label = model_switch_label(
            &selection("opus", Some("high")),
            &selection("sonnet", Some("low")),
            &facts,
        );
        assert_eq!(
            label.as_deref(),
            Some("Opus 5.5 High \u{2192} Sonnet 5.5 Low")
        );
    }

    #[test]
    fn an_unchanged_selection_or_another_provider_has_no_divider() {
        let a = selection("opus", Some("high"));
        assert_eq!(model_switch_label(&a, &a.clone(), &facts), None);
        let mut other = selection("opus", Some("high"));
        other.provider = ProviderKind::OpenCode;
        assert_eq!(model_switch_label(&a, &other, &facts), None);
        // An effort stated on one side only is not a change.
        assert_eq!(
            model_switch_label(
                &selection("opus", None),
                &selection("opus", Some("high")),
                &facts
            ),
            None
        );
    }

    fn turn(id: &str, at: i64, selection: Option<ProviderSelection>) -> Turn {
        Turn {
            id: TurnId::from(id),
            thread_id: ochre_core::ThreadId::from("t"),
            status: TurnStatus::Completed,
            created_at: at,
            started_at: Some(at),
            ended_at: Some(at + 1),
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
            provider: None,
            provider_instance: None,
            selection,
            folder_checkpoints: Default::default(),
            checkpoint_root: None,
            own_session: false,
        }
    }

    #[test]
    fn dividers_chain_from_the_turn_before_and_skip_handoffs() {
        let turns = vec![
            turn("a", 1, Some(selection("opus", None))),
            turn("b", 2, Some(selection("sonnet", None))),
            turn("c", 3, Some(selection("sonnet", None))),
            turn("d", 4, Some(selection("opus", None))),
            turn("legacy", 5, None),
        ];
        let handed: HashSet<TurnId> = [TurnId::from("d")].into();
        let found = model_switches(&turns, &handed, &facts);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found.get(&TurnId::from("b")).map(String::as_str),
            Some("Opus 5.5 \u{2192} Sonnet 5.5")
        );
    }

    fn pick(kind: ProviderKind) -> ProviderPick {
        ProviderPick {
            kind,
            instance: None,
            model: Some("m".into()),
        }
    }

    #[test]
    fn a_handoff_is_pending_when_the_pick_leaves_the_last_provider() {
        let turns = vec![turn("a", 1, Some(selection("opus", None)))];
        let mine = pick(ProviderKind::ClaudeCode);
        let (from, to) =
            pending_handoff(&turns, true, &mine, &pick(ProviderKind::OpenCode)).unwrap();
        assert_eq!(from.provider, ProviderKind::ClaudeCode);
        assert_eq!(from.model.as_deref(), Some("opus"));
        assert_eq!(to.provider, ProviderKind::OpenCode);
        assert_eq!(to.model.as_deref(), Some("m"));
        // The same provider needs none.
        assert!(pending_handoff(&turns, true, &mine, &pick(ProviderKind::ClaudeCode)).is_none());
        // Nothing visible, nothing to hand off.
        assert!(pending_handoff(&turns, false, &mine, &pick(ProviderKind::OpenCode)).is_none());
        // No turn has started: no prior run.
        let mut queued = turn("a", 1, Some(selection("opus", None)));
        queued.started_at = None;
        queued.status = TurnStatus::Queued;
        assert!(pending_handoff(&[queued], true, &mine, &pick(ProviderKind::OpenCode)).is_none());
        // A turn from before selections were recorded ran on the thread's provider.
        let old = vec![turn("a", 1, None)];
        let (from, _) = pending_handoff(&old, true, &mine, &pick(ProviderKind::OpenCode)).unwrap();
        assert_eq!(from.provider, ProviderKind::ClaudeCode);
    }
}
