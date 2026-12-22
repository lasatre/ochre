//! Reactions on the description and the conversation's comments (T3's `PullRequestReactions`):
//! one pill per emoji with its count, the viewer's own highlighted, and a picker for the rest.

use std::collections::BTreeMap;
use std::sync::Arc;

use ochre_i18n::t;
use ochre_wire::github_pr::Reaction;
use rune::{Color, El, col, el, row, text};
use rune_kit::{Kit, Menu, MenuItem};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::pr_detail::DetailView;
use crate::pr_page::Reply;
use crate::view::glyph;

/// The subject name of the description in the reactions map.
pub(crate) const DESCRIPTION: &str = "";
/// The most comments whose reactions are read at once.
const MAX_SUBJECTS: usize = 30;

/// What a reaction can be put on: comments, review comments and reviews.
pub(crate) fn can_react(id: &str) -> bool {
    ["comment:", "review-comment:", "review:"]
        .iter()
        .any(|p| id.starts_with(p))
}

fn emoji(content: &str) -> &'static str {
    match content {
        "+1" => "👍",
        "-1" => "👎",
        "laugh" => "😄",
        "hooray" => "🎉",
        "confused" => "😕",
        "heart" => "❤️",
        "rocket" => "🚀",
        _ => "👀",
    }
}

/// T3's `pullRequestReactionName`.
fn name(content: &str) -> String {
    match content {
        "+1" => t!("thumbs up", context = "reaction emoji name"),
        "-1" => t!("thumbs down", context = "reaction emoji name"),
        "laugh" => t!("laugh", context = "reaction emoji name"),
        "hooray" => t!("hooray", context = "reaction emoji name"),
        "confused" => t!("confused", context = "reaction emoji name"),
        "heart" => t!("heart", context = "reaction emoji name"),
        "rocket" => t!("rocket", context = "reaction emoji name"),
        _ => t!("eyes", context = "reaction emoji name"),
    }
}

/// T3's `formatConjunctionList`, joined with the catalog's list phrases.
pub(crate) fn conjunction(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => t!(
            "{first} and {second}",
            context = "list of two",
            first = first.as_str(),
            second = second.as_str()
        ),
        _ => {
            let mut list = t!(
                "{first}, and {last}",
                context = "last two items of a list of three or more",
                first = items[items.len() - 2].as_str(),
                last = items[items.len() - 1].as_str()
            );
            for item in items[..items.len() - 2].iter().rev() {
                list = t!(
                    "{first}, {rest}",
                    context = "an item followed by the rest of a list",
                    first = item.as_str(),
                    rest = list
                );
            }
            list
        }
    }
}

/// T3's `pullRequestReactionTooltip`: who reacted, the viewer first when the host left them
/// out of the names, at most three names and then a count of the rest.
fn tooltip(reaction: &Reaction) -> String {
    let count = reaction.count as usize;
    let mut names: Vec<String> = Vec::new();
    if reaction.mine.is_some() && reaction.actors.len() < count {
        names.push(t!(
            "You",
            context = "the viewer, in a list of people who reacted"
        ));
    }
    names.extend(reaction.actors.iter().cloned());
    names.truncate(3.min(count));
    let others = count.saturating_sub(names.len());
    if others > 0 {
        let others = others as u64;
        names.push(if names.is_empty() {
            t!(
                "{count, plural, one {{count} person} other {{count} people}}",
                count = others
            )
        } else {
            t!(
                "{count, plural, one {{count} other} other {{count} others}}",
                count = others
            )
        });
    }
    let names = conjunction(&names);
    match reaction.content.as_str() {
        "+1" => t!("{names} reacted with thumbs up emoji", names = names),
        "-1" => t!("{names} reacted with thumbs down emoji", names = names),
        "laugh" => t!("{names} reacted with laugh emoji", names = names),
        "hooray" => t!("{names} reacted with hooray emoji", names = names),
        "confused" => t!("{names} reacted with confused emoji", names = names),
        "heart" => t!("{names} reacted with heart emoji", names = names),
        "rocket" => t!("{names} reacted with rocket emoji", names = names),
        _ => t!("{names} reacted with eyes emoji", names = names),
    }
}

pub(crate) type Reactions = BTreeMap<String, Vec<Reaction>>;
/// What a read of several subjects' reactions answers.
pub(crate) type Found = Vec<(Option<String>, Vec<Reaction>)>;

impl AppState {
    /// Reads the reactions of the description and the comments the activity holds.
    pub(crate) fn load_pr_reactions(&mut self, key: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr.details.get(key) else {
            return;
        };
        let mut subjects: Vec<Option<String>> = vec![None];
        if let Some(a) = view.activity.data.as_deref() {
            subjects.extend(
                a.comments
                    .iter()
                    .filter(|c| can_react(&c.id))
                    .take(MAX_SUBJECTS)
                    .map(|c| Some(c.id.clone())),
            );
            for id in a
                .threads
                .iter()
                .flat_map(|t| &t.comments)
                .filter_map(|c| c.id)
                .map(|id| format!("review-comment:{id}"))
            {
                if subjects.len() > MAX_SUBJECTS * 2 {
                    break;
                }
                if !subjects.contains(&Some(id.clone())) {
                    subjects.push(Some(id));
                }
            }
        }
        let (api, k) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Reactions {
                key: k,
                result: api.reactions(&target, subjects).await,
            }))
        });
    }

    pub(crate) fn pr_reactions_reply(&mut self, key: &str, result: Result<Found, String>) {
        if let (Some(view), Ok(found)) = (self.pr_view_mut(key), result) {
            for (subject, list) in found {
                view.reactions.insert(subject.unwrap_or_default(), list);
            }
        }
    }

    fn react(&mut self, key: &str, subject: &str, content: &str, on: bool) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        self.pr.react_menu = None;
        let (api, k, s, c) = (
            self.pr_api(),
            key.to_owned(),
            subject.to_owned(),
            content.to_owned(),
        );
        self.spawn_message(async move {
            let subject = (!s.is_empty()).then_some(s);
            Incoming::Pr(Box::new(Reply::Reacted {
                key: k,
                result: api.react(&target, subject, &c, on).await,
            }))
        });
    }

    pub(crate) fn pr_reacted_reply(&mut self, key: &str, result: Result<(), String>) {
        if result.is_err() {
            self.toast(
                t!("The reaction could not be saved"),
                None,
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
        self.load_pr_reactions(key);
    }
}

/// The pills of one subject; `picker` adds the "add a reaction" menu.
pub(crate) fn bar(
    state: &AppState,
    view: &DetailView,
    key: &str,
    subject: &str,
    picker: Option<&mut Vec<El>>,
    kit: &Kit,
) -> Option<El> {
    let shown = view
        .reactions
        .get(subject)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let (k, sub) = (key.to_owned(), subject.to_owned());
    let react: React = Arc::new(move |state, content, on| state.react(&k, &sub, content, on));
    let sub = subject.to_owned();
    let toggle: Toggle = Arc::new(move |state| {
        state.pr.react_menu = if state.pr.react_menu.as_deref() == Some(&sub) {
            None
        } else {
            Some(sub.clone())
        };
    });
    let close: Toggle = Arc::new(|state| state.pr.react_menu = None);
    let open = state.pr.react_menu.as_deref() == Some(subject);
    pills(
        &Pills {
            prefix: "pr",
            shown,
            subject,
            open,
            react,
            toggle,
            close,
        },
        picker,
        kit,
    )
}

/// What a subject's reaction bar acts on, so a pull request and an issue share the pills.
pub(crate) type React = Arc<dyn Fn(&mut AppState, &str, bool) + Send + Sync>;
pub(crate) type Toggle = Arc<dyn Fn(&mut AppState) + Send + Sync>;

pub(crate) struct Pills<'a> {
    /// The key prefix: `pr` or `issue`.
    pub(crate) prefix: &'a str,
    pub(crate) shown: &'a [Reaction],
    pub(crate) subject: &'a str,
    pub(crate) open: bool,
    pub(crate) react: React,
    pub(crate) toggle: Toggle,
    pub(crate) close: Toggle,
}

/// The bar itself: one pill per kind, the viewer's own highlighted, and the picker.
pub(crate) fn pills(p: &Pills<'_>, picker: Option<&mut Vec<El>>, kit: &Kit) -> Option<El> {
    let (prefix, shown, subject) = (p.prefix, p.shown, p.subject);
    if shown.is_empty() && picker.is_none() {
        return None;
    }
    let mut r = row().w_full().gap(4.0).center_y().wrap();
    for (i, reaction) in shown.iter().enumerate() {
        let mine = reaction.mine.is_some();
        let (react, c) = (p.react.clone(), reaction.content.clone());
        r = r.child(
            row()
                .key(format!("{prefix}-reaction-{subject}-{i}"))
                .role("button")
                .label(t!(
                    "{reaction}, {count}",
                    context = "reaction button: reaction name and how many people used it",
                    reaction = name(&reaction.content),
                    count = reaction.count
                ))
                .help(tooltip(reaction))
                .focusable(true)
                .h(tap(24.0))
                .px(8.0)
                .gap(4.0)
                .center_y()
                .radius(12.0)
                .border(
                    1.0,
                    if mine {
                        kit.c.border_base
                    } else {
                        kit.c.border_muted
                    },
                )
                .fill(if mine {
                    kit.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| react(state, &c, !mine))
                .child(text(emoji(&reaction.content)).font(kit.ty.small))
                .child(
                    text(reaction.count.to_string())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        );
    }
    if let Some(overlays) = picker {
        let (toggle, close) = (p.toggle.clone(), p.close.clone());
        let mut menu = Menu::new(format!("{prefix}-react-menu-{subject}"))
            .label(t!("Add a reaction"))
            .trigger(
                el().key(format!("{prefix}-react-add-{subject}"))
                    .role("button")
                    .label(t!("Add a reaction"))
                    .help(t!("Add a reaction"))
                    .focusable(true)
                    .h(tap(24.0))
                    .px(6.0)
                    .center()
                    .radius(12.0)
                    .border(1.0, kit.c.border_muted)
                    .hover(kit.c.hover)
                    .child(glyph(&icons::PLUS, 12.0, kit.c.icon_muted))
                    .on_press(move |state: &mut AppState| toggle(state)),
            )
            .open(p.open)
            .on_close(move |state: &mut AppState| close(state))
            .min_width(120.0);
        for content in ochre_wire::github_pr::REACTION_ORDER {
            let on = shown
                .iter()
                .any(|x| x.content == content && x.mine.is_some());
            let react = p.react.clone();
            menu = menu.item(
                MenuItem::new(emoji(content))
                    .a11y_label(name(content))
                    .key(format!("{prefix}-react-{subject}-{content}"))
                    .checked(on)
                    .on_select(move |state: &mut AppState| react(state, content, !on)),
            );
        }
        r = r.child(menu.build(kit, overlays));
    }
    Some(col().w_full().child(r))
}
