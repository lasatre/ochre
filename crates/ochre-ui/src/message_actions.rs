//! T3's message actions: the copy button with its check mark (`MessageCopyButton`), "Fork from
//! this response" and "Reply to this response" on assistant messages, and the fold on a long
//! user message ("Show full message").

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ochre_core::{ItemId, ThreadId, TurnId};
use ochre_i18n::{jsx, t};
use rune::{El, Icon, Tx, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;
use ochre_wire::thread_link::{SCHEMES, thread_of};

/// T3's `ANCHORED_COPY_TOAST_TIMEOUT_MS`: how long a copy button shows its check mark.
const COPY_TICK: Duration = Duration::from_millis(1_000);

/// State of the chat view's own controls.
#[derive(Default)]
pub(crate) struct ChatState {
    /// The copy button showing its check mark.
    pub(crate) copied: Option<String>,
    /// Long user messages the user opened ("Show full message").
    pub(crate) unfolded: HashSet<String>,
    /// How tall each user message body measured, by message key.
    pub(crate) body_heights: HashMap<String, f32>,
    /// Code blocks whose "Wrap lines" was toggled (`message#block`), over the Word wrap setting.
    pub(crate) wrap_override: HashMap<String, bool>,
    /// The timelines (by scroller key) standing above their end: "Scroll to end" shows.
    pub(crate) scrolled_up: HashSet<String>,
    /// Provider status banners dismissed this session, and the providers being re-checked.
    pub(crate) dismissed_banners: HashSet<String>,
    pub(crate) refreshing: HashSet<ochre_core::ProviderKind>,
    /// "Restore branch" is checking the thread's branch out.
    pub(crate) restoring_branch: bool,
    /// The path field of the Save plan dialog.
    pub(crate) plan_path: rune::TextEdit,
    /// The path "Save to workspace" last used for a plan.
    pub(crate) last_plan_path: String,
    /// A fork from an assistant message that has not finished.
    pub(crate) forking: HashSet<String>,
}

impl ChatState {
    pub(crate) fn set_scrolled_up(&mut self, key: &str, far: bool) {
        if far {
            self.scrolled_up.insert(key.to_owned());
        } else {
            self.scrolled_up.remove(key);
        }
    }
}

impl AppState {
    /// A copy button was pressed: it shows its check mark for a moment.
    pub(crate) fn mark_copy_button(&mut self, key: String) {
        self.chat.copied = Some(key.clone());
        self.spawn_message(async move {
            crate::sleep::sleep(COPY_TICK).await;
            Incoming::CopyTickDone(key)
        });
    }

    pub(crate) fn copy_tick_done(&mut self, key: String) {
        if self.chat.copied.as_deref() == Some(&key) {
            self.chat.copied = None;
        }
    }

    /// T3's `onForkFromRun`: a new thread branching after the turn that wrote this response.
    pub(crate) fn fork_from_turn(&mut self, thread_id: ThreadId, turn_id: TurnId, key: String) {
        if !self.chat.forking.insert(key.clone()) {
            return;
        }
        let (client, from) = (self.client.clone(), self.selected.clone());
        self.spawn_message(async move {
            let result = client
                .fork_thread(&thread_id, &turn_id, "")
                .await
                .map_err(|error| crate::client_calls::engine_text(&error));
            Incoming::ForkFromTurnDone { key, from, result }
        });
    }

    /// The fork opens, unless the user went elsewhere meanwhile.
    pub(crate) fn fork_from_turn_done(
        &mut self,
        key: &str,
        from: Option<ThreadId>,
        result: Result<ThreadId, String>,
        tx: &mut Tx,
    ) {
        self.chat.forking.remove(key);
        match result {
            Ok(fork) if from.is_some() && self.selected == from => self.select_thread(fork, tx),
            Ok(_) => {}
            Err(error) => self.error = Some(error),
        }
    }
}

/// T3's `MessageCopyButton`: a ghost icon button that copies `text` and shows a check mark.
pub(crate) fn copy_button(
    state: &AppState,
    key: String,
    icon: &'static Icon,
    label: String,
    text: String,
    kit: &Kit,
) -> El {
    let copied = state.chat.copied.as_deref() == Some(key.as_str());
    let press_key = key.clone();
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover);
    if copied {
        button = button.opacity(0.9);
    } else {
        button = button.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            tx.copy(text.clone());
            state.mark_copy_button(press_key.clone());
        });
    }
    button.child(if copied {
        glyph(&icons::CHECK, 15.0, kit.c.text_accent)
    } else {
        glyph(icon, 15.0, kit.c.icon_muted)
    })
}

/// T3's "Fork from this response" button.
pub(crate) fn fork_button(state: &AppState, item_id: &ItemId, turn_id: &TurnId, kit: &Kit) -> El {
    let key = format!("fork-{item_id}");
    let busy = state.chat.forking.contains(&key);
    let turn_id = turn_id.clone();
    let press_key = key.clone();
    let label = t!("Fork from this response");
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .opacity(if busy { 0.5 } else { 1.0 })
        .on_press(move |state: &mut AppState| {
            if let Some(thread) = state.selected.clone() {
                state.fork_from_turn(thread, turn_id.clone(), press_key.clone());
            }
        })
        .child(glyph(&icons::GIT_FORK, 15.0, kit.c.icon_muted))
}

/// T3's "Reply to this response" button.
fn reply_button(item_id: &ItemId, kit: &Kit) -> El {
    let item_id = item_id.clone();
    let label = t!("Reply to this response");
    el().key(format!("reply-{item_id}"))
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.reply_to_response(&item_id, tx))
        .child(glyph(&icons::REPLY, 15.0, kit.c.icon_muted))
}

/// The meta row under an assistant message: copy, fork, reply, then the time (T3's order). It
/// comes with the pointer, unless it `stays`.
pub(crate) fn assistant_meta(buttons: Vec<El>, time: El, stays: bool) -> El {
    let meta = row().h(28.0).center_y().gap(2.0);
    let meta = if stays {
        meta
    } else {
        meta.group_opacity(crate::layout::at_rest(), 1.0)
    };
    meta.children(buttons).child(time)
}

/// The buttons under assistant message `item_id`: copy (only the last message of a turn, as
/// T3's `showAssistantCopyButton`), and fork once the turn has finished.
pub(crate) fn assistant_buttons(
    state: &AppState,
    item_id: &ItemId,
    source: &str,
    kit: &Kit,
) -> Vec<El> {
    use ochre_core::ItemKind;
    let Some(thread) = state.thread.as_ref() else {
        return Vec::new();
    };
    let Some(item) = thread.items.iter().find(|i| &i.id == item_id) else {
        return Vec::new();
    };
    let terminal = thread
        .items
        .iter()
        .rfind(|i| i.turn_id == item.turn_id && matches!(i.kind, ItemKind::AssistantText { .. }))
        .is_some_and(|last| &last.id == item_id);
    let finished = thread
        .turns
        .iter()
        .find(|turn| turn.id == item.turn_id)
        .is_some_and(|turn| !turn.status.is_open());
    let mut buttons = Vec::new();
    if terminal && !source.trim().is_empty() {
        buttons.push(copy_button(
            state,
            format!("copy-{item_id}"),
            &icons::COPY,
            t!("Copy message"),
            source.to_owned(),
            kit,
        ));
    }
    if finished {
        buttons.push(fork_button(state, item_id, &item.turn_id, kit));
    }
    if finished && !source.trim().is_empty() {
        buttons.push(reply_button(item_id, kit));
        buttons.extend(crate::read_aloud_ui::button(
            state,
            &item_id.to_string(),
            source,
            kit,
        ));
    }
    buttons
}

/// T3's `RESPONSE_OPENING_LENGTH`: how much of a response a reply quotes.
const RESPONSE_OPENING_LENGTH: usize = 300;

impl AppState {
    /// "Reply to this response": the composer's next message carries a reference to it.
    pub(crate) fn reply_to_response(&mut self, item_id: &ItemId, tx: &mut Tx) {
        use ochre_core::ItemKind;
        let Some(thread) = &self.thread else {
            return;
        };
        let thread_id = thread.summary.thread.id.to_string();
        let Some(source) = thread.items.iter().find_map(|i| match &i.kind {
            ItemKind::AssistantText { text } if &i.id == item_id => Some(text.clone()),
            ItemKind::ToolCall { .. } if &i.id == item_id => crate::view::sent_message_of(i),
            _ => None,
        }) else {
            return;
        };
        let rendered = rune_kit::markdown::Rendered::new(&source);
        let shown = rendered.texts().collect::<Vec<&str>>().join("\n");
        let start = shown.len() - shown.trim_start().len();
        let mut end = start;
        let mut units = 0;
        for (at, c) in shown[start..].char_indices() {
            units += c.len_utf16();
            if units > RESPONSE_OPENING_LENGTH {
                break;
            }
            end = start + at + c.len_utf8();
        }
        let end = start + shown[start..end].trim_end().len();
        let Some(citation) =
            crate::review::Citation::new(&thread_id, &item_id.to_string(), &shown, start..end)
        else {
            return;
        };
        self.cs_mut().reply_to = Some((citation.link(), citation.label()));
        tx.focus("composer", false);
    }

    /// Sending: the reply becomes the reference chip at the start of the message.
    pub(crate) fn apply_reply(&mut self) {
        let Some((link, label)) = self.cs().reply_to.clone() else {
            return;
        };
        if self.cs().edit.text.trim().is_empty() && self.cs().pending.is_empty() {
            return;
        }
        self.cs_mut().reply_to = None;
        let edit = &mut self.cs_mut().edit;
        if edit.pills().any(|(_, id)| id == link) {
            return;
        }
        edit.set_caret(0);
        edit.insert_pill(link, &label);
        edit.insert(" ");
    }
}

/// T3's reply banner: "Replying to", the quoted opening (press to scroll to it) and "Cancel reply".
pub(crate) fn reply_banner(state: &AppState, kit: &Kit) -> Option<El> {
    let (link, label) = state.cs().reply_to.clone()?;
    let message_id = crate::review::Citation::parse(&link)?.message_id;
    Some(
        row()
            .key("reply-to")
            .role("status")
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(glyph(&icons::REPLY, 14.0, kit.c.icon_muted))
            .child(
                text(t!(
                    "Replying to",
                    context = "banner title; the message being replied to follows"
                ))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
            )
            .child(
                text(label)
                    .key("reply-to-source")
                    .role("button")
                    .focusable(true)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        if state
                            .thread
                            .as_ref()
                            .is_some_and(|t| t.summary.thread.id.to_string() == link_thread(&link))
                        {
                            state.follow.jump("timeline");
                            tx.scroll_into_view(message_id.clone());
                        }
                    }),
            )
            .child(
                el().key("reply-cancel")
                    .role("button")
                    .label(t!("Cancel reply"))
                    .help(t!("Cancel reply"))
                    .size(tap(24.0), tap(24.0))
                    .center()
                    .radius(kit.radius.sm)
                    .focusable(true)
                    .hover(kit.c.hover)
                    .on_press(|state: &mut AppState| state.cs_mut().reply_to = None)
                    .child(glyph(&icons::CLOSE, 13.0, kit.c.icon_muted)),
            ),
    )
}

fn link_thread(link: &str) -> String {
    crate::review::Citation::parse(link)
        .map(|c| c.thread_id)
        .unwrap_or_default()
}

/// The link target of a user message's inline attachment (T3's attachment chips).
/// A saved key in a sent message (T3's `SavedSecretChip`): its name, nothing to open.
pub(crate) const SECRET_LINK: &str = "ochre-secret:";
pub(crate) const ATTACHMENT_LINK: &str = "ochre-attachment:";
/// A reference that opens nothing (a context chip whose file was not imported).
pub(crate) const LABEL_LINK: &str = "ochre-label:";
/// T3's `COLLAPSED_USER_MESSAGE` fold: it clips at `max-h-44` (11rem) and folds only when the
/// body is at least twice that tall.
const FOLDED_HEIGHT: f32 = 176.0;
const FOLD_FADE: f32 = 28.0;

/// A user message as Markdown (T3's `USER_MESSAGE_MARKDOWN`): the references are links with a
/// look of their own. Returns the source and where body positions land in it.
fn user_markdown(body: &str, refs: &[crate::view::InlineRef]) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(body.len() + refs.len() * 24);
    // (body position, bytes added just before it), for mapping highlights.
    let mut added: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    for reference in refs {
        out.push_str(&body[at..reference.range.start]);
        let target = match &reference.file {
            Some(file) if file.starts_with(crate::view::THREAD_CHIP) || file == SECRET_LINK => {
                file.clone()
            }
            Some(file) => format!("{ATTACHMENT_LINK}{file}"),
            None => LABEL_LINK.to_owned(),
        };
        out.push('[');
        added.push((reference.range.start, 1));
        for (i, c) in body[reference.range.clone()].char_indices() {
            // Escaped parentheses would be a formula.
            if c.is_ascii_punctuation() && !matches!(c, '(' | ')') {
                out.push('\\');
                added.push((reference.range.start + i, 1));
            }
            out.push(c);
        }
        let close = format!("](<{target}>)");
        added.push((reference.range.end, close.len()));
        out.push_str(&close);
        at = reference.range.end;
    }
    out.push_str(&body[at..]);
    let tags = html_starts(&out);
    let mut escapes = Vec::with_capacity(tags.len());
    for tag in &tags {
        // Where that is in the body: what was added before it does not count.
        let mut before = 0;
        for (at, len) in &added {
            if at + before < *tag {
                before += len;
            }
        }
        escapes.push((tag - before, 1));
    }
    for tag in tags.iter().rev() {
        out.insert(*tag, '\\');
    }
    added.extend(escapes);
    added.sort_by_key(|(at, _)| *at);
    (out, added)
}

/// Where a `<` would start HTML, which is not drawn: a person's message shows it as it was typed
/// (T3's `parseRawHtml={false}`). In order.
fn html_starts(source: &str) -> Vec<usize> {
    use pulldown_cmark::{Event, Options, Parser};
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut starts: Vec<usize> = Vec::new();
    // Text after an escaped tag is read anew, and may hold more. A block is many lines, so each
    // round takes every line that starts with a tag; the bound is for hostile input.
    let mut escaped = source.to_owned();
    for _ in 0..32 {
        let mut found: Vec<usize> = Vec::new();
        for (event, range) in Parser::new_ext(&escaped, options).into_offset_iter() {
            if matches!(event, Event::Html(_) | Event::InlineHtml(_))
                && let Some(i) = escaped[range.clone()].find('<')
            {
                found.push(range.start + i);
            }
        }
        if found.is_empty() {
            break;
        }
        for position in found.into_iter().rev() {
            escaped.insert(position, '\\');
            let index = starts.partition_point(|s| *s < position);
            for later in &mut starts[index..] {
                *later += 1;
            }
            starts.insert(index, position);
        }
    }
    // From places in the escaped text to places in the source.
    starts.iter().enumerate().map(|(i, s)| s - i).collect()
}

impl AppState {
    /// Opens a message's file: beside the host with the system's program, in a page as a
    /// download from the host, from a paired machine saved where the person says, and from any
    /// other in the host's own editor.
    pub(crate) fn open_attachment(&mut self, file: &str, tx: &mut Tx) {
        if self.platform.host_is_local() {
            let path = self.platform.attachments_dir().join(file);
            let url = crate::chat_links::file_url(&path);
            self.open_host_url(&url, tx);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.platform.paired() {
            let asset = ochre_wire::workspace::AssetRef::Attachment {
                file: file.to_owned(),
            };
            self.save_from_host(asset, file, tx);
            return;
        }
        #[cfg(target_arch = "wasm32")]
        if self.page().is_some() {
            self.open_page_attachment(file);
            return;
        }
        let (client, file) = (self.client.clone(), file.to_owned());
        self.ask_then(
            async move {
                let asset = ochre_wire::workspace::AssetRef::Attachment { file };
                client
                    .open_asset_on_host(asset)
                    .await
                    .map_err(|e| e.message())
            },
            |state, opened| {
                if let Err(error) = opened {
                    state.say(error);
                }
            },
        );
    }

    /// A sent picture and the name its message gives it.
    fn sent_picture(&self, file: &str) -> (String, String) {
        let items = self.thread.iter().flat_map(|t| &t.items);
        let name = items
            .filter_map(|item| match &item.kind {
                ochre_core::ItemKind::UserMessage { text } if text.contains(file) => Some(text),
                _ => None,
            })
            .flat_map(|text| ochre_wire::attachments::references(text))
            .find(|link| link.file == file)
            .map(|link| link.label);
        (file.to_owned(), name.unwrap_or_else(|| file.to_owned()))
    }

    /// A link in a chat message: an attachment or thread chip of a user message, else as any link.
    pub(crate) fn open_chat_link(&mut self, url: &str, force_system: bool, tx: &mut Tx) {
        if let Some(thread) = url.strip_prefix(crate::view::THREAD_CHIP) {
            self.open_thread_chip(ochre_core::ThreadId::from(thread), tx.mods().cmd, tx);
        } else if let Some(file) = url.strip_prefix(ATTACHMENT_LINK) {
            // T3's image chip expands the picture; a file's opens the file.
            if ochre_wire::attachments::image_type(file).is_some() {
                let picture = self.sent_picture(file);
                self.open_lightbox(vec![picture], 0, tx);
            } else {
                self.open_attachment(file, tx);
            }
        } else if url == LABEL_LINK || url == SECRET_LINK {
        } else if let Some(id) = thread_of(url) {
            // Opens the thread, as a thread chip does.
            self.open_thread_chip(ochre_core::ThreadId::from(id), tx.mods().cmd, tx);
        } else if let Some(target) = self.file_link(url) {
            self.open_file_link(&target, force_system, tx);
        } else if let Some(media) = self.linked_web_media(url).filter(|_| !force_system) {
            self.open_media(media, tx);
        } else {
            self.open_link(url, force_system, tx);
        }
    }
}

/// The body of a user message: Markdown, folded when it is tall (T3's "Show full message").
pub(crate) fn user_body(
    state: &AppState,
    item: &ochre_core::Item,
    body: &str,
    refs: &[crate::view::InlineRef],
    kit: &Kit,
) -> El {
    let key = item.id.to_string();
    let (source, added) = user_markdown(body, refs);
    let to_source = |pos: usize, end: bool| {
        pos + added
            .iter()
            .filter(|(at, _)| if end { *at < pos } else { *at <= pos })
            .map(|(_, len)| *len)
            .sum::<usize>()
    };
    let marks = crate::find::plain_marks(state, item, body, kit, |r| {
        to_source(r.start, false)..to_source(r.end, true)
    });
    let marks = crate::broadcast::marks(&source, marks);
    // Links read against the bubble, not the page.
    let kit = &{
        let mut on_bubble = kit.clone();
        on_bubble.c.bg_base = kit.c.layer_02;
        on_bubble
    };
    let markdown = crate::md::with_fence_titles(
        rune_kit::Markdown::new(source.as_str()).hard_breaks(true),
        &source,
        state,
        &key,
        kit,
    )
    .highlights(marks)
    .selectable(true)
    .wrap_anywhere(true)
    .build(kit);
    let height = state.chat.body_heights.get(&key).copied().unwrap_or(0.0);
    let tall = height >= 2.0 * FOLDED_HEIGHT;
    let revealed = crate::find::current_in(state, &item.id).is_some();
    let open = state.chat.unfolded.contains(&key) || revealed;
    let measure_key = key.clone();
    let content = rune::col()
        .w_full()
        .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            if state.chat.body_heights.insert(measure_key.clone(), rect[3]) != Some(rect[3]) {
                tx.live_only();
            }
        })
        .child(markdown);
    let mut clip = rune::col().w_full().child(content);
    if tall && !open {
        clip = clip
            .max_h(FOLDED_HEIGHT)
            .clip_fade_linear(0.0, 0.0, 0.0, FOLD_FADE);
    }
    let toggle_key = key.clone();
    let label = if open {
        t!("Show less")
    } else {
        t!("Show full message")
    };
    rune::col().w_full().child(clip).children(tall.then(|| {
        row().w_full().justify_end().pt(6.0).child(
            rune_kit::Button::new(label)
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Ghost)
                .on_press(move |state: &mut AppState| {
                    if !state.chat.unfolded.remove(&toggle_key) {
                        state.chat.unfolded.insert(toggle_key.clone());
                    }
                })
                .build(kit)
                .key(format!("unfold-{key}")),
        )
    }))
}

/// What the label over a sent message says (T3's `resolveUserMessageDelivery`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// A turn that never started: the agent never got the message.
    NotSent,
    Steered,
    /// A steer the turn ended on before the agent confirmed reading it.
    Cancelled,
}

/// `items` and `turn` are the message's thread and turn. Ochre learns that a steer went unread
/// only when the turn ends, so T3's "waiting to be read" is not shown.
pub(crate) fn delivery(
    items: &[ochre_core::Item],
    turn: Option<&ochre_core::Turn>,
    item: &ochre_core::Item,
) -> Option<Delivery> {
    use ochre_core::{ItemKind, TurnStatus};
    let said = |i: &ochre_core::Item| matches!(i.kind, ItemKind::UserMessage { .. });
    let mut in_turn = items.iter().filter(|i| i.turn_id == item.turn_id);
    let first = in_turn.clone().find(|i| said(i))?;
    if first.id == item.id {
        return turn
            .is_some_and(|t| {
                t.started_at.is_none() && matches!(t.status, TurnStatus::Failed { .. })
            })
            .then_some(Delivery::NotSent);
    }
    if turn.is_some_and(|t| t.cancelled_steers.contains(&item.id)) {
        return Some(Delivery::Cancelled);
    }
    // Only the first of consecutive steers is labelled, as T3's `continuesSteer`.
    let above = in_turn.by_ref().take_while(|i| i.id != item.id).last()?;
    (!said(above) || above.id == first.id).then_some(Delivery::Steered)
}

/// T3's `UserMessageDeliveryMarker`: "Steer" over a message that joined a running turn, and
/// what became of one the agent may not have got.
pub(crate) fn steer_marker(state: &AppState, item: &ochre_core::Item, kit: &Kit) -> Option<El> {
    let thread = state.thread.as_ref()?;
    let turn = thread.turns.iter().find(|t| t.id == item.turn_id);
    let delivery = if thread.items.iter().any(|i| i.id == item.id) {
        delivery(&thread.items, turn, item)
    } else {
        // On its way: labelled as it will be.
        let sent = state.sent_steers(&thread.summary.thread.id, &item.turn_id);
        let items: Vec<_> = thread.items.iter().cloned().chain(sent).collect();
        delivery(&items, turn, item)
    }?;
    let small = |s: String, color| text(s).font(kit.ty.small).color(color);
    let marker = row()
        .key(format!("steer-{}", item.id))
        .gap(4.0)
        .pr(4.0)
        .center_y();
    if delivery == Delivery::NotSent {
        return Some(marker.child(small(t!("Not sent"), kit.c.danger.fg)));
    }
    let cancelled = delivery == Delivery::Cancelled;
    let help = if cancelled {
        t!("Stopped before the agent confirmed reading this. It may not have been delivered.")
    } else {
        t!("Steered the active turn")
    };
    Some(
        marker
            .help(help)
            .child(glyph(&icons::REDO_2, 12.0, kit.c.text_muted))
            .child(small(
                t!(
                    "Steer",
                    context = "noun, a message that steers the running turn"
                ),
                kit.c.text_muted,
            ))
            .children(cancelled.then(|| small("\u{b7}".into(), kit.c.text_muted)))
            .children(
                cancelled
                    .then(|| small(t!("Cancelled", context = "steer status"), kit.c.danger.fg)),
            ),
    )
}

/// T3's `ScrollToEndButton`: over the timeline's end while it is scrolled up, with what waits
/// there (the queued messages).
pub(crate) fn scroll_to_end(state: &AppState, key: &str, kit: &Kit) -> El {
    let queued = state.queued().len();
    let summary = (queued > 0).then(|| {
        t!(
            "{count, plural, one {{count} queued} other {{count} queued}}",
            count = queued
        )
    });
    let scroller = key.to_owned();
    row()
        .pin(Some(0.0), None, Some(0.0), Some(12.0))
        .justify_center()
        .child(
            row()
                .key(format!("scroll-to-end-{key}"))
                .role("button")
                .label(jsx!("Scroll to end"))
                .focusable(true)
                .h(tap(28.0))
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(999.0)
                .fill(kit.c.layer_02)
                .border(1.0, kit.c.border_muted)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.follow.follow(&scroller);
                    tx.scroll_to_bottom(scroller.clone())
                })
                .child(glyph(&icons::CHEVRON_DOWN, 14.0, kit.c.icon_muted))
                .child(
                    text(jsx!("Scroll to end"))
                        .font(kit.ty.small)
                        .color(kit.c.text_base),
                )
                .children(summary.map(|summary| {
                    text(format!("\u{b7} {summary}"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                })),
        )
}

/// The thread links a reply shows as an address: `<ochre-thread://...>`, or one an agent wrote
/// without the brackets. Not those in code, and not the target of a link with words of its own.
fn bare_thread_links(source: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    use pulldown_cmark::{Event, LinkType, Parser, Tag, TagEnd};
    let mut found: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
    // Inside a code block, a link or a picture.
    let mut covered = 0usize;
    for (event, range) in Parser::new(source).into_offset_iter() {
        match event {
            Event::Start(Tag::Link {
                link_type: LinkType::Autolink,
                ..
            }) => {
                covered += 1;
                let url = source[range.clone()].trim_matches(['<', '>']);
                if thread_of(url).is_some() {
                    found.push((range, url));
                }
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => covered += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                covered = covered.saturating_sub(1)
            }
            Event::Text(_) if covered == 0 => {
                let text = &source[range.clone()];
                let mut from = 0;
                while let Some(start) = SCHEMES
                    .iter()
                    .filter_map(|scheme| Some(from + text[from..].find(scheme)?))
                    .min()
                {
                    let end = text[start..]
                        .find(|c: char| !(c.is_ascii_alphanumeric() || ":/-_".contains(c)))
                        .map_or(text.len(), |length| start + length);
                    let after_word = text[..start].ends_with(|c: char| c.is_alphanumeric());
                    let url = &text[start..end];
                    if !after_word && thread_of(url).is_some() {
                        found.push((range.start + start..range.start + end, url));
                    }
                    from = end;
                }
            }
            _ => {}
        }
    }
    found
}

/// A reply's thread links labelled with the thread's title, which the renderer draws as T3's
/// thread chips (the link text is otherwise the address itself).
pub(crate) fn with_thread_titles<'a>(
    state: &AppState,
    source: &'a str,
) -> std::borrow::Cow<'a, str> {
    if !SCHEMES.iter().any(|scheme| source.contains(scheme)) {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len());
    let mut done = 0;
    for (range, url) in bare_thread_links(source) {
        out.push_str(&source[done..range.start]);
        done = range.end;
        let title = thread_of(url)
            .and_then(|id| {
                state
                    .summary_of(&ochre_core::ThreadId::from(id))
                    .map(|s| s.thread.title.clone())
            })
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| t!("Thread"));
        let label: String = title
            .chars()
            .flat_map(|c| {
                let escaped = c.is_ascii_punctuation().then_some('\\');
                escaped.into_iter().chain(std::iter::once(c))
            })
            .collect();
        out.push_str(&format!("[{label}]({url})"));
    }
    out.push_str(&source[done..]);
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::user_markdown;
    use crate::view::InlineRef;

    #[test]
    fn a_message_says_when_it_was_cancelled_or_not_sent() {
        use super::{Delivery, delivery};
        use ochre_core::{Item, ItemId, ItemKind, ThreadId, TurnId, TurnStatus};
        let said = |text: &str| Item {
            id: ItemId::new(),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("u"),
            kind: ItemKind::UserMessage { text: text.into() },
            created_at: 0,
        };
        let items = vec![said("go"), said("a"), said("b")];
        let mut turn = crate::view::tests::turn(TurnStatus::Interrupted);
        turn.cancelled_steers = vec![items[2].id.clone()];
        assert_eq!(
            delivery(&items, Some(&turn), &items[1]),
            Some(Delivery::Steered)
        );
        assert_eq!(
            delivery(&items, Some(&turn), &items[2]),
            Some(Delivery::Cancelled),
            "also behind another steer"
        );
        turn.status = TurnStatus::Failed {
            message: "no".into(),
        };
        turn.started_at = None;
        assert_eq!(
            delivery(&items, Some(&turn), &items[0]),
            Some(Delivery::NotSent)
        );
        turn.started_at = Some(1);
        assert_eq!(delivery(&items, Some(&turn), &items[0]), None);
    }

    #[test]
    fn a_thread_link_is_found_with_or_without_its_brackets() {
        let found = |source: &'static str| -> Vec<&str> {
            super::bare_thread_links(source)
                .into_iter()
                .map(|(range, url)| {
                    assert!(source[range].contains(url));
                    url
                })
                .collect()
        };
        assert_eq!(
            found(
                "It's about to start: t3-thread://01a2-b. And <ochre-thread://c>, (ochre-thread://d)"
            ),
            ["t3-thread://01a2-b", "ochre-thread://c", "ochre-thread://d"]
        );
        assert_eq!(
            found("- **ochre-thread://e**\n- <t3-thread://v2/env/f>"),
            ["ochre-thread://e", "t3-thread://v2/env/f"]
        );
        for kept in [
            "`ochre-thread://a`",
            "```\nochre-thread://a\n```",
            "[the fix](ochre-thread://a)",
            "[ochre-thread://a](ochre-thread://a)",
            "ochre-thread:// alone",
        ] {
            assert!(found(kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn a_name_with_a_number_in_parentheses_is_no_formula() {
        let (body, refs) = crate::view::inline_refs(
            "[image.png](attachment:one.png) or [image.png](attachment:two.png)?",
        );
        let (source, _) = user_markdown(&body, &refs);
        assert!(source.contains("[image\\.png (2)]("), "{source}");
    }

    #[test]
    fn what_looks_like_html_in_a_message_is_shown_as_typed() {
        let shown = |body: &str| {
            let (source, added) = user_markdown(body, &[]);
            let mut text = String::new();
            for event in pulldown_cmark::Parser::new(&source) {
                use pulldown_cmark::Event;
                match event {
                    Event::Text(t) | Event::Code(t) => text.push_str(&t),
                    Event::SoftBreak | Event::HardBreak => text.push('\n'),
                    Event::Html(t) | Event::InlineHtml(t) => panic!("{body:?} lost {t:?}"),
                    _ => {}
                }
            }
            // Every position of the body is found again in the source.
            for (i, c) in body.char_indices() {
                let shift: usize = added
                    .iter()
                    .filter(|(at, _)| *at <= i)
                    .map(|(_, n)| n)
                    .sum();
                assert!(
                    source[i + shift..].starts_with(c),
                    "{body:?} at {i}: {source:?}"
                );
            }
            text
        };
        for body in [
            "<hello>",
            "<some words>",
            "<b>bold</b> and <i>more</i>",
            "before <tag> after",
            "<div>\n<p>one</p>\n</div>",
            "<!-- a remark -->",
            "a < b and c > d",
            "\u{e9}t\u{e9} <ok> \u{e9}",
        ] {
            assert_eq!(shown(body), body);
        }
        // Code and links stay what they are.
        let kept = "`<b>` and <https://example.com>";
        assert_eq!(user_markdown(kept, &[]).0, kept);
        let (source, _) = user_markdown("```\n<b>\n```", &[]);
        assert_eq!(source, "```\n<b>\n```");
    }

    #[test]
    fn references_become_escaped_links_and_positions_follow() {
        let body = "see a*b and more";
        let refs = vec![InlineRef {
            range: 4..7,
            file: Some("t-1.png".into()),
        }];
        let (source, added) = user_markdown(body, &refs);
        assert_eq!(source, "see [a\\*b](<ochre-attachment:t-1.png>) and more");
        // "and" starts at 8 in the body and lands after the inserted bytes.
        let shift: usize = added
            .iter()
            .filter(|(at, _)| *at <= 8)
            .map(|(_, n)| n)
            .sum();
        assert_eq!(&source[8 + shift..8 + shift + 3], "and");
    }
}
