//! Reactions on the description and the conversation's comments (T3's `PullRequestReactions`):
//! one pill per emoji with its count, the viewer's own highlighted, and a picker for the rest.

use std::collections::BTreeMap;

use ochre_engine::github_pr::Reaction;
use ochre_i18n::t;
use rune::{Color, El, col, el, row, text};
use rune_kit::{Kit, Menu, MenuItem};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::pr_detail::DetailView;
use crate::pr_page::Reply;
use crate::view::glyph;

/// The subject name of the description in the reactions map.
pub(crate) const DESCRIPTION: &str = "";
/// The most comments whose reactions are read at once.
const MAX_SUBJECTS: usize = 30;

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
                    .filter(|c| c.id.starts_with("comment:") || c.id.starts_with("review-comment:"))
                    .take(MAX_SUBJECTS)
                    .map(|c| Some(c.id.clone())),
            );
        }
        let (ochre, k) = (self.ochre.clone(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Reactions {
                key: k,
                result: ochre.pr_page_reactions(&target, subjects).await,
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
        let (ochre, k, s, c) = (
            self.ochre.clone(),
            key.to_owned(),
            subject.to_owned(),
            content.to_owned(),
        );
        self.spawn_message(async move {
            let subject = (!s.is_empty()).then_some(s);
            Incoming::Pr(Box::new(Reply::Reacted {
                key: k,
                result: ochre.pr_page_react(&target, subject, &c, on).await,
            }))
        });
    }

    pub(crate) fn pr_reacted_reply(&mut self, key: &str, result: Result<(), String>) {
        if result.is_err() {
            self.toast(
                t!("The reaction could not be saved"),
                None,
                true,
                ochre_engine::source_control::Cta::None,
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
    if shown.is_empty() && picker.is_none() {
        return None;
    }
    let mut r = row().w_full().gap(4.0).center_y().wrap();
    for (i, reaction) in shown.iter().enumerate() {
        let mine = reaction.mine.is_some();
        let (k, s, c) = (key.to_owned(), subject.to_owned(), reaction.content.clone());
        r = r.child(
            row()
                .key(format!("pr-reaction-{subject}-{i}"))
                .role("button")
                .label(format!("{}, {}", emoji(&reaction.content), reaction.count))
                .focusable(true)
                .h(24.0)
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
                .on_press(move |state: &mut AppState| state.react(&k, &s, &c, !mine))
                .child(text(emoji(&reaction.content)).font(kit.ty.small))
                .child(
                    text(reaction.count.to_string())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        );
    }
    if let Some(overlays) = picker {
        let open = state.pr.react_menu.as_deref() == Some(subject);
        let sub = subject.to_owned();
        let mut menu = Menu::new(format!("pr-react-menu-{subject}"))
            .label(t!("Add a reaction"))
            .trigger(
                el().key(format!("pr-react-add-{subject}"))
                    .role("button")
                    .label(t!("Add a reaction"))
                    .help(t!("Add a reaction"))
                    .focusable(true)
                    .h(24.0)
                    .px(6.0)
                    .center()
                    .radius(12.0)
                    .border(1.0, kit.c.border_muted)
                    .hover(kit.c.hover)
                    .child(glyph(&icons::PLUS, 12.0, kit.c.icon_muted))
                    .on_press(move |state: &mut AppState| {
                        state.pr.react_menu = if state.pr.react_menu.as_deref() == Some(&sub) {
                            None
                        } else {
                            Some(sub.clone())
                        };
                    }),
            )
            .open(open)
            .on_close(|state: &mut AppState| state.pr.react_menu = None)
            .min_width(120.0);
        for content in ochre_engine::github_pr::REACTION_ORDER {
            let on = shown
                .iter()
                .any(|x| x.content == content && x.mine.is_some());
            let (k, s) = (key.to_owned(), subject.to_owned());
            menu = menu.item(
                MenuItem::new(emoji(content))
                    .key(format!("pr-react-{subject}-{content}"))
                    .checked(on)
                    .on_select(move |state: &mut AppState| state.react(&k, &s, content, !on)),
            );
        }
        r = r.child(menu.build(kit, overlays));
    }
    Some(col().w_full().child(r))
}
