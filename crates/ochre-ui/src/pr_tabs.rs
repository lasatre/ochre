//! The detail's Summary and Timeline tabs (T3's `PullRequestSummaryTab.tsx` and
//! `PullRequestTimelineTab.tsx`).

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use ochre_wire::forge::ForgeKind;
use ochre_wire::github::CheckStatus;
use ochre_wire::github::PrState;
use ochre_wire::github::Remark;
use ochre_wire::github_page::{Activity, CommitRow, Detail};
use ochre_wire::github_pr::ReviewThread;
use ochre_wire::pr_page::{Actor, instant};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Markdown, Menu, MenuItem, ScrollBar as _};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::pr_detail::DetailView;
use crate::view::glyph;

/// T3's `visibleBody`: a body with only HTML comments (bot bookkeeping) has no words.
pub(crate) fn visible_body(body: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| body.trim().to_owned())
}

pub(crate) fn avatar(login: &str, size: f32, kit: &Kit) -> El {
    let hue = login
        .bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32))
        % 360;
    let color = rune::oklch(0.68, 0.09, hue as f32);
    let initial: String = login
        .chars()
        .next()
        .map_or("?".into(), |c| c.to_uppercase().collect());
    el().size(size, size)
        .center()
        .radius(size / 2.0)
        .fill(color.alpha(0.25))
        .border(1.0, color.alpha(0.45))
        .child(text(initial).font(kit.ty.small).color(kit.c.text_base))
}

pub(crate) fn actor_name(actor: Option<&str>) -> String {
    actor.unwrap_or("ghost").to_owned()
}

pub(crate) fn rel(iso: &str) -> String {
    crate::diff_sources::relative_time(iso, crate::app::now_ms())
}

pub(crate) fn rel_ms(ms: i64) -> String {
    crate::diff_sources::relative_ms(ms, crate::app::now_ms())
}

pub(crate) fn section(title: String, key: &str, actions: Option<El>, body: El, kit: &Kit) -> El {
    let mut head = row().w_full().gap(8.0).center_y().child(
        text(title)
            .font(kit.ty.small_medium)
            .color(kit.c.text_muted)
            .grow(1.0),
    );
    if let Some(actions) = actions {
        head = head.child(actions);
    }
    col()
        .key(format!("pr-section-{key}"))
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .child(head)
        .child(body)
}

pub(crate) fn meta_row(icon: &'static rune::Icon, label: String, body: El, kit: &Kit) -> El {
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            row()
                .w(96.0)
                .gap(6.0)
                .center_y()
                .child(glyph(icon, 13.0, kit.c.icon_muted))
                .child(text(label).font(kit.ty.small).color(kit.c.text_muted)),
        )
        .child(body.grow(1.0).shrink().min_w(0.0))
}

/// How a reviewer last voted, by their login.
fn verdict_of<'a>(activity: Option<&'a Activity>, login: &str) -> Option<&'a str> {
    activity?
        .verdicts
        .iter()
        .find(|(who, _)| who.eq_ignore_ascii_case(login))
        .map(|(_, v)| v.as_str())
}

fn verdict_label(verdict: &str) -> String {
    match verdict {
        "approved" => t!("Approved", context = "review outcome"),
        "changes-requested" => t!("Changes requested"),
        _ => t!("Review dismissed"),
    }
}

fn reviewers_row(detail: &Detail, activity: Option<&Activity>, plus: Option<El>, kit: &Kit) -> El {
    let mut people: Vec<(String, Option<&str>)> = vec![];
    for a in &detail.reviewers {
        people.push((a.login.clone(), verdict_of(activity, &a.login)));
    }
    if let Some(activity) = activity {
        for (who, verdict) in &activity.verdicts {
            if !people.iter().any(|(p, _)| p.eq_ignore_ascii_case(who)) {
                people.push((who.clone(), Some(verdict.as_str())));
            }
        }
    }
    let body = if people.is_empty() {
        text(jsx!("None", context = "no reviewers"))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
    } else {
        let mut faces = row().gap(8.0).center_y();
        for (login, verdict) in &people {
            let ring = match verdict {
                Some("approved") => kit.c.success.fg,
                Some("changes-requested") => kit.c.danger.fg,
                Some(_) => kit.c.text_faint,
                None => Color::TRANSPARENT,
            };
            let label = match verdict {
                Some(v) => format!("{login}: {}", verdict_label(v)),
                None => login.clone(),
            };
            faces = faces.child(
                row()
                    .key(format!("pr-reviewer-{login}"))
                    .label(label.clone())
                    .help(label)
                    .gap(5.0)
                    .center_y()
                    .child(
                        el().padding(1.5)
                            .radius(10.0)
                            .border(1.5, ring)
                            .child(avatar(login, 16.0, kit)),
                    )
                    .child(
                        text(login.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_base),
                    ),
            );
        }
        faces
    };
    let body = row().gap(8.0).center_y().wrap().child(body).children(plus);
    meta_row(&icons::MESSAGES_SQUARE, jsx!("Reviewers"), body, kit)
}

fn labels_row(detail: &Detail, plus: Option<El>, kit: &Kit) -> Option<El> {
    if detail.labels.is_empty() && plus.is_none() {
        return None;
    }
    let mut chips = row().gap(4.0).center_y().wrap();
    if detail.labels.is_empty() {
        chips = chips.child(
            text(jsx!("None", context = "no labels"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for label in &detail.labels {
        chips = chips.child(crate::pr_page::label_chip(label, kit));
    }
    chips = chips.children(plus);
    Some(meta_row(&icons::PIN, jsx!("Labels"), chips, kit))
}

pub(crate) fn markdown_pub(source: &str, kit: &Kit) -> El {
    markdown(source, false, kit)
}

/// The hosts whose text holds GitHub's `:alias:` emoji (T3's `githubEmoji`).
pub(crate) fn emoji_host(forge: ForgeKind) -> bool {
    matches!(
        forge,
        ForgeKind::GitHub | ForgeKind::GitLab | ForgeKind::Forgejo
    )
}

/// Text a host holds; `emoji` when its aliases draw as emoji.
pub(crate) fn markdown(source: &str, emoji: bool, kit: &Kit) -> El {
    let shown = if emoji {
        crate::emoji_aliases::expand(source).0
    } else {
        source.into()
    };
    let source = shown.as_ref();
    crate::md::with_web_links(Markdown::new(source))
        .style(crate::md::style(kit))
        .highlights(crate::broadcast::marks(source, Vec::new()))
        .selectable(true)
        .wrap_anywhere(true)
        .build(kit)
}

fn check_icon(status: CheckStatus, kit: &Kit) -> El {
    match status {
        CheckStatus::Success => glyph(&icons::CHECK, 13.0, kit.c.success.fg),
        CheckStatus::Failure => glyph(&icons::CLOSE, 13.0, kit.c.danger.fg),
        CheckStatus::Cancelled => glyph(&icons::STOP, 13.0, kit.c.icon_faint),
        CheckStatus::Pending | CheckStatus::ActionRequired => {
            glyph(&icons::CLOCK, 13.0, kit.c.warning.fg)
        }
        CheckStatus::Skipped | CheckStatus::Neutral => glyph(&icons::MINUS, 13.0, kit.c.icon_faint),
    }
}

fn check_label(status: CheckStatus) -> String {
    match status {
        CheckStatus::Pending => t!("Running", context = "check status"),
        CheckStatus::ActionRequired => t!("Awaiting action"),
        CheckStatus::Success => t!("Passed", context = "check status"),
        CheckStatus::Failure => t!("Failed", context = "check status"),
        CheckStatus::Cancelled => t!("Cancelled", context = "check status"),
        CheckStatus::Skipped => t!("Skipped", context = "check status"),
        CheckStatus::Neutral => t!("Neutral", context = "check status"),
    }
}

fn checks_section(view: &DetailView, detail: &Detail, key: &str, kit: &Kit) -> El {
    let mut body = col().w_full().gap(2.0);
    if detail.checks.is_empty() {
        body = body.child(
            text(jsx!("No checks reported."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for (i, check) in detail.checks.iter().enumerate() {
        let url = check.url.clone();
        let mut line = row()
            .key(format!("pr-check-{i}"))
            .role("button")
            .label(check.name.clone())
            .focusable(true)
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .child(check_icon(check.status, kit))
            .child(
                text(check.name.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                text(check_label(check.status))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        if let Some(url) = url {
            line = line.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_host_url(&url, tx);
            });
        }
        body = body.child(line);
    }
    let toggle = {
        let key = key.to_owned();
        let open = view.checks_open;
        row()
            .key("pr-checks-toggle")
            .role("button")
            .label(t!("Checks", context = "CI checks section"))
            .focusable(true)
            .w_full()
            .gap(6.0)
            .center_y()
            .on_press(move |state: &mut AppState| {
                if let Some(v) = state.pr_view_mut(&key) {
                    v.checks_open = !v.checks_open;
                }
            })
            .child(glyph(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
                kit.c.icon_muted,
            ))
            .child(
                text(t!("Checks", context = "CI checks section"))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
            )
    };
    let mut out = col()
        .key("pr-section-checks")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .child(toggle);
    if view.checks_open {
        out = out.child(body);
    }
    out
}

// ---- The conversation ----

/// One comment, review or thread of the conversation, oldest first.
enum Item<'a> {
    Comment(&'a Remark),
    Thread(&'a ReviewThread),
}

impl Item<'_> {
    fn at(&self) -> i64 {
        match self {
            Item::Comment(r) => r.created_at,
            Item::Thread(t) => t
                .comments
                .first()
                .and_then(|c| instant(&c.created_at))
                .unwrap_or(0),
        }
    }
    fn finished(&self) -> bool {
        match self {
            Item::Comment(r) => r.review_state.as_deref() == Some("dismissed"),
            Item::Thread(t) => t.is_resolved,
        }
    }
    fn author(&self) -> Option<&str> {
        match self {
            Item::Comment(r) => r.author.as_deref(),
            Item::Thread(t) => t.comments.first().and_then(|c| c.author.as_deref()),
        }
    }
}

fn is_bot(login: Option<&str>) -> bool {
    login.is_some_and(|l| l.ends_with("[bot]") || l.ends_with("-bot"))
}

fn items(activity: &Activity) -> Vec<Item<'_>> {
    let mut items: Vec<Item<'_>> = activity
        .comments
        // Review comments are shown inside their threads.
        .iter()
        .filter(|r| !r.id.starts_with("review-comment:"))
        .filter(|r| r.review_state.is_some() || visible_body(&r.body).is_some())
        .map(Item::Comment)
        .collect();
    items.extend(activity.threads.iter().map(Item::Thread));
    items.sort_by_key(Item::at);
    items
}

fn review_badge(state: &str, kit: &Kit) -> Option<El> {
    let (label, color) = match state {
        "approved" => (t!("Approved", context = "review outcome"), kit.c.success.fg),
        "changes_requested" => (t!("Changes requested"), kit.c.danger.fg),
        "dismissed" => (t!("Review dismissed"), kit.c.text_faint),
        "commented" => (t!("Commented"), kit.c.text_muted),
        _ => return None,
    };
    Some(
        row()
            .px(6.0)
            .h(18.0)
            .center_y()
            .radius(9.0)
            .border(1.0, color.alpha(0.5))
            .child(text(label).font(kit.ty.small).color(color)),
    )
}

pub(crate) fn comment_head(login: &str, at: String, badge: Option<El>, kit: &Kit) -> El {
    let mut head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(avatar(login, 18.0, kit))
        .child(
            text(login.to_owned())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        );
    if let Some(b) = badge {
        head = head.child(b);
    }
    head.child(el().grow(1.0))
        .child(text(at).font(kit.ty.small).color(kit.c.text_faint))
}

pub(crate) fn card(inner: Vec<El>, key: String, kit: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01)
        .children(inner)
}

fn remark_card(
    state: &AppState,
    view: &DetailView,
    key: &str,
    remark: &Remark,
    overlays: &mut Vec<El>,
    emoji: bool,
    kit: &Kit,
) -> El {
    let login = actor_name(remark.author.as_deref());
    let mut inner = vec![comment_head(
        &login,
        rel_ms(remark.created_at),
        remark
            .review_state
            .as_deref()
            .and_then(|s| review_badge(s, kit)),
        kit,
    )];
    if let Some(body) = visible_body(&remark.body) {
        inner.push(markdown(&body, emoji, kit));
    }
    if visible_body(&remark.body).is_some() {
        let (kc, idc) = (key.to_owned(), remark.id.clone());
        inner.push(
            row().w_full().child(
                Button::new(t!("Add to chat"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| state.pr_add_to_chat(&kc, &idc))
                    .build(kit)
                    .key(format!("pr-chat-{}", remark.id)),
            ),
        );
    }
    if crate::pr_reactions::can_react(&remark.id) {
        inner.extend(crate::pr_reactions::bar(
            state,
            view,
            key,
            &remark.id,
            Some(overlays),
            kit,
        ));
    }
    card(inner, format!("pr-comment-{}", remark.id), kit)
}

fn thread_card(
    state: &AppState,
    thread: &ReviewThread,
    key: &str,
    view: &DetailView,
    overlays: &mut Vec<El>,
    emoji: bool,
    kit: &Kit,
) -> El {
    let mut inner: Vec<El> = vec![];
    let place = thread
        .line
        .map_or_else(|| thread.path.clone(), |l| format!("{}:{l}", thread.path));
    let mut head = row().w_full().gap(8.0).center_y().child(
        text(place)
            .font(kit.ty.mono)
            .color(kit.c.text_muted)
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if thread.is_outdated {
        head = head.child(
            text(t!("Outdated"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    if thread.is_resolved {
        head = head.child(
            text(t!("Resolved", context = "review thread state"))
                .font(kit.ty.small)
                .color(kit.c.success.fg),
        );
    }
    inner.push(head);
    for (i, c) in thread.comments.iter().enumerate() {
        let login = actor_name(c.author.as_deref());
        let at = rel(&c.created_at);
        let mut piece = col().w_full().gap(6.0);
        if i > 0 {
            piece = piece
                .pl(12.0)
                .border_sides([0.0, 0.0, 0.0, 2.0], kit.c.border_muted);
        }
        piece = piece.child(comment_head(&login, at, None, kit));
        if let Some(body) = visible_body(&c.body) {
            piece = piece.child(markdown(&body, emoji, kit));
        }
        if let Some(id) = c.id {
            piece = piece.children(crate::pr_reactions::bar(
                state,
                view,
                key,
                &format!("review-comment:{id}"),
                Some(overlays),
                kit,
            ));
        }
        inner.push(piece);
    }
    if thread.next_comments_cursor.is_some() {
        inner.push(
            text(t!("More comments could not be loaded"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    // Reply and resolve.
    let replying = view
        .reply
        .as_ref()
        .filter(|(id, _)| *id == thread.id)
        .map(|(_, e)| e);
    let (k1, k2, k3) = (key.to_owned(), key.to_owned(), key.to_owned());
    let (id1, id2, id3) = (thread.id.clone(), thread.id.clone(), thread.id.clone());
    let resolved = thread.is_resolved;
    let mut actions = row().gap(6.0).center_y().child(
        Button::new(jsx!("Reply"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |state: &mut AppState| {
                if let Some(v) = state.pr_view_mut(&k1) {
                    v.reply = Some((id1.clone(), TextEdit::default()));
                }
            })
            .build(kit)
            .key(format!("pr-reply-{}", thread.id)),
    );
    actions = actions.child(
        Button::new(if resolved {
            t!("Unresolve conversation")
        } else {
            t!("Resolve conversation")
        })
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |state: &mut AppState| state.pr_resolve_thread(&k2, &id2, !resolved))
        .build(kit)
        .key(format!("pr-resolve-{}", thread.id)),
    );
    if !resolved {
        // T3's per-finding "Fix in a thread": the branch in a worktree, this thread quoted.
        let (kf, idf) = (key.to_owned(), thread.id.clone());
        actions = actions.child(
            Button::new(t!("Fix in a thread"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.pr_fix_thread(&kf, &idf))
                .build(kit)
                .key(format!("pr-fix-{}", thread.id)),
        );
    }
    if thread
        .comments
        .iter()
        .any(|c| visible_body(&c.body).is_some())
    {
        let (kc, idc) = (key.to_owned(), thread.id.clone());
        actions = actions.child(
            Button::new(t!("Add to chat"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.pr_add_to_chat(&kc, &idc))
                .build(kit)
                .key(format!("pr-chat-{}", thread.id)),
        );
    }
    inner.push(actions);
    if let Some(edit) = replying {
        let empty = edit.text.trim().is_empty();
        inner.push(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    crate::broadcast::TextArea::new(edit)
                        .label(t!("Reply"))
                        .placeholder(t!("Reply"))
                        .width(None)
                        .auto_grow(2, 6)
                        .on_edit(|state: &mut AppState| {
                            &mut state
                                .active_pr_view_mut()
                                .reply
                                .get_or_insert_with(|| (String::new(), TextEdit::default()))
                                .1
                        })
                        .build(kit)
                        .key(format!("pr-reply-input-{}", thread.id)),
                )
                .child(
                    row().gap(6.0).justify_end().child(
                        Button::new(jsx!("Reply"))
                            .control_size(ControlSize::Small)
                            .disabled(empty)
                            .on_press(move |state: &mut AppState| state.pr_post_reply(&k3, &id3))
                            .build(kit)
                            .key("pr-reply-send"),
                    ),
                ),
        );
    }
    card(inner, format!("pr-thread-{}", thread.id), kit)
}

impl AppState {
    pub(crate) fn active_pr_view_mut(&mut self) -> &mut DetailView {
        let key = self.active_pr().map(|t| t.key()).unwrap_or_default();
        self.pr.details.entry(key).or_default()
    }

    pub(crate) fn pr_resolve_thread(&mut self, key: &str, thread: &str, resolved: bool) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let (api, key_owned, thread) = (self.pr_api(), key.to_owned(), thread.to_owned());
        self.spawn_message(async move {
            let result = api.resolve_thread(&target, &thread, resolved).await;
            crate::app::Incoming::Pr(Box::new(crate::pr_page::Reply::Acted {
                key: key_owned,
                action: "thread",
                result,
            }))
        });
    }

    pub(crate) fn pr_post_reply(&mut self, key: &str, thread: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let Some((_, edit)) = view.reply.take() else {
            return;
        };
        let body = edit.text.trim().to_owned();
        if body.is_empty() {
            return;
        }
        let (api, key_owned, thread) = (self.pr_api(), key.to_owned(), thread.to_owned());
        self.spawn_message(async move {
            let result = api.comment(&target, &body, Some(&thread)).await;
            crate::app::Incoming::Pr(Box::new(crate::pr_page::Reply::Acted {
                key: key_owned,
                action: "reply",
                result,
            }))
        });
    }
}

fn comments_section(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let activity = view.activity.data.as_deref();
    let loaded = activity.map_or(0, |a| items(a).len() as u64);
    let title = t!(
        "Comments ({count})",
        count = detail.comment_count.max(loaded)
    );
    let (filter_key, order_key) = (key.to_owned(), key.to_owned());
    let hidden_count = activity.map_or(0, |a| {
        items(a)
            .iter()
            .filter(|i| hidden_by_filter(i, view))
            .count()
    });
    let filter = Menu::new("pr-comment-filter")
        .label(t!("Filter comments"))
        .trigger(
            row()
                .key("pr-comment-filter-trigger")
                .role("button")
                .label(t!("Filter comments"))
                .focusable(true)
                .h(tap(24.0))
                .px(6.0)
                .gap(4.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| {
                    state.pr.menu = if state.pr.menu == crate::pr_page::Dropdown::CommentFilter {
                        crate::pr_page::Dropdown::None
                    } else {
                        crate::pr_page::Dropdown::CommentFilter
                    }
                })
                .child(glyph(&icons::SLIDERS, 12.0, kit.c.icon_muted))
                .child(
                    text(if hidden_count > 0 {
                        t!(
                            "{count, plural, one {{count} hidden} other {{count} hidden}}",
                            count = hidden_count
                        )
                    } else {
                        t!("Filter", context = "noun, filter menu")
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        )
        .open(state.pr.menu == crate::pr_page::Dropdown::CommentFilter)
        .on_close(|state: &mut AppState| state.pr.menu = crate::pr_page::Dropdown::None)
        .group_label(jsx!("Show", context = "which comments to show"))
        .item(
            MenuItem::new(jsx!("Bot comments"))
                .key("pr-filter-bots")
                .checked(!view.hide_bots)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = crate::pr_page::Dropdown::None;
                    if let Some(v) = state.pr_view_mut(&filter_key) {
                        v.hide_bots = !v.hide_bots;
                    }
                }),
        )
        .item(
            MenuItem::new(jsx!("Resolved or dismissed"))
                .key("pr-filter-resolved")
                .checked(view.show_resolved)
                .on_select({
                    let key = key.to_owned();
                    move |state: &mut AppState| {
                        state.pr.menu = crate::pr_page::Dropdown::None;
                        if let Some(v) = state.pr_view_mut(&key) {
                            v.show_resolved = !v.show_resolved;
                        }
                    }
                }),
        );
    let filter = filter.build(kit, overlays);
    let oldest = view.comments_oldest_first;
    let order = row()
        .key("pr-comment-order")
        .role("button")
        .label(if oldest {
            t!("Show newest comments first")
        } else {
            t!("Show oldest comments first")
        })
        .focusable(true)
        .h(tap(24.0))
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            if let Some(v) = state.pr_view_mut(&order_key) {
                v.comments_oldest_first = !v.comments_oldest_first;
            }
        })
        .child(glyph(&icons::ARROW_RIGHT_LEFT, 12.0, kit.c.icon_muted))
        .child(
            text(if oldest {
                t!("Oldest first")
            } else {
                t!("Newest first")
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
    let mut body = col().w_full().gap(10.0);
    match (activity, &view.activity.error) {
        (None, Some(error)) => {
            body = body.child(
                text(error.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap(),
            );
        }
        (None, None) => {
            body = body.child(
                text(t!("Loading..."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        (Some(activity), _) => {
            let mut all = items(activity);
            let total = all.len();
            all.retain(|i| !hidden_by_filter(i, view));
            if !oldest {
                all.reverse();
            }
            if total == 0 {
                body = body.child(
                    text(jsx!("No comments yet."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                );
            } else if all.is_empty() {
                body = body.child(
                    text(if total == 1 {
                        t!("The only comment is hidden by the filter.")
                    } else {
                        t!(
                            "{count, plural, one {All {count} comments are hidden by the filter.} other {All {count} comments are hidden by the filter.}}",
                            count = total
                        )
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                );
            }
            for item in all {
                body = body.child(match item {
                    Item::Comment(r) => {
                        remark_card(state, view, key, r, overlays, emoji_host(detail.forge), kit)
                    }
                    Item::Thread(t) => {
                        thread_card(state, t, key, view, overlays, emoji_host(detail.forge), kit)
                    }
                });
            }
            if activity.threads_truncated {
                body = body.child(
                    text(t!("This conversation is only partially loaded."))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                );
            }
        }
    }
    section(
        title,
        "comments",
        Some(row().gap(2.0).child(filter).child(order)),
        body,
        kit,
    )
}

fn hidden_by_filter(item: &Item<'_>, view: &DetailView) -> bool {
    (view.hide_bots
        && is_bot(item.author())
        && !matches!(item, Item::Comment(r) if r.review_state.as_deref().is_some_and(|s| s == "approved" || s == "changes_requested")))
        || (!view.show_resolved && item.finished())
}

pub(crate) fn summary(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let activity = view.activity.data.as_deref();
    let reviewer_plus = crate::pr_edit::picker(state, view, detail, key, false, kit, overlays);
    let label_plus = crate::pr_edit::picker(state, view, detail, key, true, kit, overlays);
    let mut meta =
        col()
            .w_full()
            .gap(8.0)
            .child(reviewers_row(detail, activity, reviewer_plus, kit));
    if let Some(labels) = labels_row(detail, label_plus, kit) {
        meta = meta.child(labels);
    }
    let description = visible_body(&detail.body).unwrap_or_default();
    let desc = if description.trim().is_empty() {
        markdown(&jsx!("_No description provided._"), false, kit)
    } else {
        let k = key.to_owned();
        let editable = crate::pr_edit::can_edit(detail);
        let (shown, changes) = if emoji_host(detail.forge) {
            crate::emoji_aliases::expand(&description)
        } else {
            (description.as_str().into(), Vec::new())
        };
        let md = crate::md::with_web_links(Markdown::new(shown.as_ref()))
            .style(crate::md::style(kit))
            .highlights(crate::broadcast::marks(&shown, Vec::new()))
            .selectable(true)
            .wrap_anywhere(true);
        // T3 lets the checkboxes of the description toggle for someone who can edit it.
        if editable {
            md.on_task(move |state: &mut AppState, _, offset, checked| {
                let offset = crate::emoji_aliases::source_offset(&changes, offset);
                state.toggle_description_task(&k, offset, checked)
            })
        } else {
            md
        }
        .build(kit)
    };
    let desc = crate::pr_edit::description_view(view, detail, key, desc, kit);
    let desc = col()
        .w_full()
        .gap(8.0)
        .child(desc)
        .children(crate::pr_reactions::bar(
            state,
            view,
            key,
            crate::pr_reactions::DESCRIPTION,
            Some(overlays),
            kit,
        ));
    col()
        .key("pr-summary")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(col().w_full().px(16.0).pt(10.0).pb(4.0).child(meta))
        .child(section(jsx!("Description"), "description", None, desc, kit))
        .child(checks_section(view, detail, key, kit))
        .child(comments_section(state, view, detail, key, kit, overlays))
        .scroll_bar(kit)
}

// ---- Timeline ----

enum Event<'a> {
    Opened(Option<&'a Actor>, &'a str),
    Commit(&'a CommitRow),
    Comment(&'a Remark),
    Thread(&'a ReviewThread),
    Merged(Option<&'a Actor>, &'a str),
    Closed(&'a str),
}

impl Event<'_> {
    fn at(&self) -> i64 {
        match self {
            Event::Opened(_, at) | Event::Merged(_, at) | Event::Closed(at) => {
                instant(at).unwrap_or(0)
            }
            Event::Commit(c) => instant(&c.committed_at).unwrap_or(0),
            Event::Comment(r) => r.created_at,
            Event::Thread(t) => t
                .comments
                .first()
                .and_then(|c| instant(&c.created_at))
                .unwrap_or(0),
        }
    }
}

fn event_row(
    icon: &'static rune::Icon,
    tint: Color,
    who: Option<&str>,
    title: String,
    at: i64,
    body: Option<El>,
    kit: &Kit,
) -> El {
    let mut head = row().w_full().gap(8.0).center_y().child(
        el().size(22.0, 22.0)
            .center()
            .radius(11.0)
            .fill(tint.alpha(0.14))
            .child(glyph(icon, 12.0, tint)),
    );
    if let Some(who) = who {
        head = head.child(
            text(who.to_owned())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        );
    }
    head = head
        .child(
            text(title)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .child(text(rel_ms(at)).font(kit.ty.small).color(kit.c.text_faint));
    let mut out = col().w_full().gap(6.0).child(head);
    if let Some(body) = body {
        out = out.child(el().pl(30.0).child(body));
    }
    out
}

pub(crate) fn timeline(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
) -> El {
    let emoji = emoji_host(detail.forge);
    let _ = (state, key);
    let Some(activity) = view.activity.data.as_deref() else {
        return col().key("pr-timeline").w_full().grow(1.0).center().child(
            text(
                view.activity
                    .error
                    .clone()
                    .unwrap_or_else(|| t!("Loading...")),
            )
            .font(kit.ty.small)
            .color(if view.activity.error.is_some() {
                kit.c.danger.fg
            } else {
                kit.c.text_muted
            })
            .wrap()
            .max_w(420.0),
        );
    };
    let mut events: Vec<Event<'_>> =
        vec![Event::Opened(detail.author.as_ref(), &detail.created_at)];
    events.extend(activity.commits.iter().map(Event::Commit));
    for r in &activity.comments {
        if r.id.starts_with("review-comment:") {
            continue;
        }
        if r.review_state.is_none() && visible_body(&r.body).is_none() {
            continue;
        }
        events.push(Event::Comment(r));
    }
    events.extend(activity.threads.iter().map(Event::Thread));
    match (&detail.merged_at, &detail.closed_at) {
        (Some(at), _) => events.push(Event::Merged(detail.merged_by.as_ref(), at)),
        (None, Some(at)) => events.push(Event::Closed(at)),
        _ => {}
    }
    events.sort_by_key(Event::at);
    if !view.timeline_oldest_first {
        events.reverse();
    }
    let mut list = col().w_full().px(16.0).py(12.0).gap(14.0);
    for event in events {
        let at = event.at();
        list = list.child(match event {
            Event::Opened(actor, _) => event_row(
                &icons::GIT_PR,
                kit.c.success.fg,
                actor.map(|a| a.login.as_str()),
                t!(
                    "opened this {term, select, mr {merge request} cr {change request} other {pull request}}",
                    term = ochre_i18n::wording::term().icu()
                ),
                at,
                None,
                kit,
            ),
            Event::Commit(c) => event_row(
                &icons::GIT_COMMIT,
                kit.c.icon_muted,
                c.author.as_ref().map(|a| a.login.as_str()),
                t!("Commit {sha}", sha = c.sha.chars().take(7).collect::<String>()),
                at,
                Some(
                    text(c.headline.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .wrap()
                        ,
                ),
                kit,
            ),
            Event::Comment(r) => {
                let title = match r.review_state.as_deref() {
                    Some("approved") => t!("Approved", context = "review outcome"),
                    Some("changes_requested") => t!("Changes requested"),
                    Some(_) => t!("reviewed"),
                    None => t!("commented"),
                };
                let tint = match r.review_state.as_deref() {
                    Some("approved") => kit.c.success.fg,
                    Some("changes_requested") => kit.c.danger.fg,
                    _ => kit.c.icon_muted,
                };
                event_row(
                    &icons::MESSAGE_CIRCLE,
                    tint,
                    r.author.as_deref(),
                    title,
                    at,
                    visible_body(&r.body).map(|b| markdown(&b, emoji, kit)),
                    kit,
                )
            }
            Event::Thread(t) => {
                let first = t.comments.first();
                let place = t
                    .line
                    .map_or_else(|| t.path.clone(), |l| format!("{}:{l}", t.path));
                let mut body = col().w_full().gap(6.0).child(
                    text(place)
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .truncate(),
                );
                if let Some(c) = first
                    && let Some(b) = visible_body(&c.body)
                {
                    body = body.child(markdown(&b, emoji, kit));
                }
                if t.comments.len() > 1 {
                    body = body.child(
                        text(t!(
                            "{count, plural, one {{count} reply} other {{count} replies}}",
                            count = t.comments.len() - 1
                        ))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                    );
                }
                event_row(
                    &icons::MESSAGE_CIRCLE,
                    kit.c.icon_muted,
                    first.and_then(|c| c.author.as_deref()),
                    t!("commented"),
                    at,
                    Some(body),
                    kit,
                )
            }
            Event::Merged(actor, _) => event_row(
                &icons::GIT_MERGE,
                crate::theme::color("#c4b5fd"),
                actor.map(|a| a.login.as_str()),
                t!(
                    "{term, select, mr {Merge request} cr {Change request} other {Pull request}} merged",
                    term = ochre_i18n::wording::term().icu()
                ),
                at,
                None,
                kit,
            ),
            Event::Closed(_) => event_row(
                &icons::GIT_PR_CLOSED,
                crate::theme::color("#fca5a5"),
                None,
                t!(
                    "{term, select, mr {Merge request} cr {Change request} other {Pull request}} closed",
                    term = ochre_i18n::wording::term().icu()
                ),
                at,
                None,
                kit,
            ),
        });
    }
    col()
        .key("pr-timeline")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(list)
        .scroll_bar(kit)
}

#[allow(dead_code)]
fn unused(_: &Detail, _: PrState, _: TextInput) {}
