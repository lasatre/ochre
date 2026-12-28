//! T3's issue detail (`components/issue/IssueDetailPanel.tsx`, `IssueCommentComposer.tsx`,
//! `IssueThreadLinks.tsx`): one issue with its state menu, editable title and description,
//! labels and assignees pickers, linked pull requests, the activity (comments and events) with
//! older comments on request, the comment composer, and linking to a thread. It is shown beside
//! the issues page's list and as a tab of a thread's right panel.

use std::collections::BTreeMap;

use crate::broadcast::{TextArea, TextInput};
use crate::dialog::Dialog;
use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use ochre_wire::issues::Update;
use ochre_wire::issues::service::LinkedThread;
use ochre_wire::issues::service::{IssueError, Ref};
use ochre_wire::issues::{Candidates, Category, Comment, Detail, Event};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, ScrollBar as _};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::issue_page::{Reply, key_of_ref, state_glyph, tracker_name};
use crate::layout::tap;
use crate::pr_tabs::{actor_name, avatar, card, comment_head, meta_row, rel, section};
use crate::view::glyph;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DetailMenu {
    #[default]
    None,
    State,
    Labels,
    Assignees,
    Audience,
}

/// T3's assignee people search, for a tracker whose picker lists only the first pages.
#[derive(Default)]
pub(crate) struct AssigneeSearch {
    pub(crate) query: TextEdit,
    pub(crate) results: Vec<ochre_wire::issues::AssigneeCandidate>,
    pub(crate) loading: bool,
    pub(crate) searched: bool,
    pub(crate) error: Option<String>,
    pub(crate) seq: u64,
}

pub(crate) enum Load {
    Loading,
    Failed(String),
    Loaded,
}

pub(crate) struct DetailView {
    pub(crate) r: Option<Ref>,
    pub(crate) load: Load,
    pub(crate) detail: Option<Box<Detail>>,
    /// Older comments read past the first page, oldest first, and where more carry on.
    pub(crate) older: Vec<Comment>,
    pub(crate) older_cursor: Option<String>,
    pub(crate) older_loading: bool,
    pub(crate) comment: TextEdit,
    pub(crate) public: bool,
    pub(crate) posting: bool,
    pub(crate) menu: DetailMenu,
    /// The subject whose reaction picker is open: `""` for the description, else a comment id.
    pub(crate) react_menu: Option<String>,
    pub(crate) assignee_search: Option<Box<AssigneeSearch>>,
    pub(crate) candidates: Option<Candidates>,
    pub(crate) candidates_loading: bool,
    pub(crate) title: Option<TextEdit>,
    pub(crate) body: Option<TextEdit>,
    /// What is being written, so its control reads busy.
    pub(crate) busy: Option<&'static str>,
    /// A refresh that failed while the issue is still shown.
    pub(crate) linked_threads: Vec<LinkedThread>,
}

impl Default for DetailView {
    fn default() -> Self {
        DetailView {
            r: None,
            load: Load::Loading,
            detail: None,
            older: vec![],
            older_cursor: None,
            older_loading: false,
            comment: TextEdit::default(),
            public: false,
            posting: false,
            menu: DetailMenu::None,
            react_menu: None,
            assignee_search: None,
            candidates: None,
            candidates_loading: false,
            title: None,
            body: None,
            busy: None,
            linked_threads: vec![],
        }
    }
}

fn issue_error(e: &IssueError) -> String {
    e.detail()
}

impl AppState {
    pub(crate) fn issue_view(&self, key: &str) -> Option<&DetailView> {
        self.issues.details.get(key).map(|b| &**b)
    }

    pub(crate) fn issue_view_mut(&mut self, key: &str) -> Option<&mut DetailView> {
        self.issues.details.get_mut(key).map(|b| &mut **b)
    }

    fn issue_ref_of(&self, key: &str) -> Option<Ref> {
        self.issues.refs.get(key).cloned()
    }

    /// Selects an issue beside the list, reading it when it is new.
    pub(crate) fn open_issue(&mut self, r: Ref) {
        let key = key_of_ref(&r);
        self.issues.refs.insert(key.clone(), r.clone());
        self.issues.selected = Some(key.clone());
        self.issues.menu = crate::issue_page::Dropdown::None;
        let known = self.issues.details.contains_key(&key);
        let view = self.issues.details.entry(key.clone()).or_default();
        view.r = Some(r);
        if !known {
            self.load_issue_detail(&key);
        }
    }

    pub(crate) fn load_issue_detail(&mut self, key: &str) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        if let Some(view) = self.issue_view_mut(key)
            && view.detail.is_none()
        {
            view.load = Load::Loading;
        }
        let (api, key) = (self.issue_api(), key.to_owned());
        self.spawn_message(async move {
            let result = api.detail(r).await.map(Box::new);
            Incoming::Issue(Box::new(Reply::Detail { key, result }))
        });
    }

    pub(crate) fn issue_detail_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Detail { key, result } => {
                let linked = result.as_ref().ok().map(|d| {
                    ochre_core::issue_identity(
                        &d.summary.tracker,
                        &d.summary.host,
                        &d.summary.scope,
                        &d.summary.key,
                    )
                });
                if let Some(identity) = &linked {
                    self.load_linked_threads(&key, identity);
                }
                let Some(view) = self.issue_view_mut(&key) else {
                    return;
                };
                match result {
                    Ok(d) => {
                        view.older.clear();
                        view.older_cursor = d.comments_cursor.clone();
                        view.detail = Some(d);
                        view.load = Load::Loaded;
                    }
                    Err(e) => {
                        view.load = Load::Failed(issue_error(&e));
                    }
                }
            }
            Reply::Comments { key, result } => {
                let Some(view) = self.issue_view_mut(&key) else {
                    return;
                };
                view.older_loading = false;
                match result {
                    Ok(page) => {
                        // Older pages come before what is shown.
                        let mut next = page.comments;
                        next.append(&mut view.older);
                        view.older = next;
                        view.older_cursor = page.next_cursor;
                    }
                    Err(_) => {
                        self.toast(
                            t!("Older comments could not be read"),
                            None,
                            true,
                            ochre_wire::source_control::Cta::None,
                        );
                    }
                }
            }
            Reply::Candidates { key, result } => {
                if let Some(view) = self.issue_view_mut(&key) {
                    view.candidates_loading = false;
                    if let Ok(c) = result {
                        view.candidates = Some(c);
                    }
                }
            }
            Reply::People { key, seq, result } => {
                if let Some(search) = self
                    .issue_view_mut(&key)
                    .and_then(|v| v.assignee_search.as_mut())
                    .filter(|s| s.seq == seq)
                {
                    search.loading = false;
                    search.searched = true;
                    match result {
                        Ok(c) => {
                            search.results = c.assignees;
                            search.error = None;
                        }
                        Err(e) => search.error = Some(issue_error(&e)),
                    }
                }
            }
            Reply::Acted {
                key,
                action,
                result,
            } => {
                if let Some(view) = self.issue_view_mut(&key) {
                    view.busy = None;
                    if action == "comment" {
                        view.posting = false;
                    }
                }
                let none = ochre_wire::source_control::Cta::None;
                match result {
                    Ok(()) => {
                        if action == "comment"
                            && let Some(view) = self.issue_view_mut(&key)
                        {
                            view.comment.replace_text("");
                        }
                        if action == "link" || action == "unlink" {
                            self.refresh_linked_threads(&key);
                        } else {
                            self.load_issue_detail(&key);
                            self.load_issue_list(false);
                        }
                    }
                    Err(e) => {
                        let (title, fallback) = match action {
                            "comment" => (
                                t!("The comment could not be posted"),
                                t!("The tracker refused it."),
                            ),
                            "state" => (
                                t!("The state could not be changed"),
                                t!("The tracker refused it."),
                            ),
                            "link" => {
                                (t!("Could not link the issue"), t!("The server refused it."))
                            }
                            "unlink" => (
                                t!("Could not unlink the issue"),
                                t!("The server refused it."),
                            ),
                            "labels" => {
                                (t!("Could not change labels"), t!("The tracker refused it."))
                            }
                            "assignees" => (
                                t!("Could not change assignees"),
                                t!("The tracker refused it."),
                            ),
                            _ => (
                                t!("The issue could not be updated"),
                                t!("The tracker refused it."),
                            ),
                        };
                        let detail = issue_error(&e);
                        self.toast(
                            title,
                            Some(if detail.is_empty() { fallback } else { detail }),
                            true,
                            none,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn refresh_linked_threads(&mut self, key: &str) {
        let Some(identity) = self.issue_view(key).and_then(|v| {
            v.detail.as_ref().map(|d| {
                ochre_core::issue_identity(
                    &d.summary.tracker,
                    &d.summary.host,
                    &d.summary.scope,
                    &d.summary.key,
                )
            })
        }) else {
            return;
        };
        self.load_linked_threads(key, &identity);
        self.refresh_thread_after_link();
    }

    /// Asks which threads an issue is linked to, most recently active first.
    fn load_linked_threads(&mut self, key: &str, identity: &str) {
        let key = key.to_owned();
        self.call_then::<ochre_wire::method::LinkedIssueThreads>(
            ochre_wire::issues::service::IdentityParams {
                identity: identity.to_owned(),
            },
            move |state, threads| {
                if let Some(view) = state.issue_view_mut(&key) {
                    view.linked_threads = threads.map(|t| t.threads).unwrap_or_default();
                }
            },
        );
    }

    pub(crate) fn load_older_comments(&mut self, key: &str) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        let Some(cursor) = view.older_cursor.clone() else {
            return;
        };
        if view.older_loading {
            return;
        }
        view.older_loading = true;
        let (api, key) = (self.issue_api(), key.to_owned());
        self.spawn_message(async move {
            let result = api.comments(r, cursor).await;
            Incoming::Issue(Box::new(Reply::Comments { key, result }))
        });
    }

    fn act(
        &mut self,
        key: &str,
        action: &'static str,
        job: impl std::future::Future<Output = Result<(), IssueError>> + Send + 'static,
    ) {
        if let Some(view) = self.issue_view_mut(key) {
            view.busy = Some(action);
        }
        let key = key.to_owned();
        self.spawn_message(async move {
            let result = job.await;
            Incoming::Issue(Box::new(Reply::Acted {
                key,
                action,
                result,
            }))
        });
    }

    /// Reacts to the description (`subject` empty) or a comment, or takes the reaction back.
    pub(crate) fn issue_react(&mut self, key: &str, subject: &str, content: &str, on: bool) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        if let Some(view) = self.issue_view_mut(key) {
            view.react_menu = None;
        }
        let api = self.issue_api();
        let subject = (!subject.is_empty()).then(|| subject.to_owned());
        let content = content.to_owned();
        self.act(key, "react", async move {
            api.react(r, subject, content, on).await
        });
    }

    pub(crate) fn issue_post_comment(&mut self, key: &str) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        let body = view.comment.text.clone();
        if body.trim().is_empty() || view.posting {
            return;
        }
        let audience = view
            .detail
            .as_ref()
            .filter(|d| d.comment_audiences)
            .map(|_| if view.public { "public" } else { "internal" }.to_owned());
        view.posting = true;
        let api = self.issue_api();
        self.act(key, "comment", async move {
            api.comment(r, body, audience).await
        });
    }

    pub(crate) fn issue_set_state_to(&mut self, key: &str, state: String) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let api = self.issue_api();
        self.act(key, "state", async move { api.set_state(r, state).await });
    }

    fn issue_update(&mut self, key: &str, action: &'static str, update: Update) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let api = self.issue_api();
        self.act(key, action, async move { api.update(r, update).await });
    }

    fn issue_save_title(&mut self, key: &str) {
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        let Some(edit) = view.title.take() else {
            return;
        };
        let title = edit.text.trim().to_owned();
        let unchanged = view
            .detail
            .as_ref()
            .is_some_and(|d| d.summary.title == title);
        if title.is_empty() || unchanged {
            return;
        }
        self.issue_update(
            key,
            "title",
            Update {
                title: Some(title),
                ..Update::default()
            },
        );
    }

    fn issue_save_body(&mut self, key: &str) {
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        let Some(edit) = view.body.take() else {
            return;
        };
        if view.detail.as_ref().is_some_and(|d| d.body == edit.text) {
            return;
        }
        self.issue_update(
            key,
            "body",
            Update {
                body: Some(edit.text.clone()),
                ..Update::default()
            },
        );
    }

    /// Reads the labels and people a scope offers, when a picker opens.
    fn load_issue_candidates(&mut self, key: &str) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        if view.candidates.is_some() || view.candidates_loading {
            return;
        }
        view.candidates_loading = true;
        let scope = ochre_wire::issues::service::ScopeRef {
            project_id: r.project_id.clone(),
            tracker: r.tracker.clone(),
            host: r.host.clone(),
            scope: r.scope.clone(),
        };
        let (api, key) = (self.issue_api(), key.to_owned());
        self.spawn_message(async move {
            let result = api.candidates(scope, None).await;
            Incoming::Issue(Box::new(Reply::Candidates { key, result }))
        });
    }

    /// Searches the tracker for people to assign, by what the search box holds.
    fn issue_search_people(&mut self, key: &str) {
        let Some(r) = self.issue_ref_of(key) else {
            return;
        };
        let Some(search) = self
            .issue_view_mut(key)
            .and_then(|v| v.assignee_search.as_mut())
        else {
            return;
        };
        let text = search.query.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        search.seq += 1;
        search.loading = true;
        let seq = search.seq;
        let scope = ochre_wire::issues::service::ScopeRef {
            project_id: r.project_id.clone(),
            tracker: r.tracker.clone(),
            host: r.host.clone(),
            scope: r.scope.clone(),
        };
        let (api, key) = (self.issue_api(), key.to_owned());
        self.spawn_message(async move {
            let result = api.candidates(scope, Some(text)).await;
            Incoming::Issue(Box::new(Reply::People { key, seq, result }))
        });
    }

    /// Assigns a person the search found, beside the assignees the picker knows.
    fn issue_assign_found(&mut self, key: &str, id: &str) {
        let Some(view) = self.issue_view_mut(key) else {
            return;
        };
        view.assignee_search = None;
        let mut next: Vec<String> = match (&view.detail, &view.candidates) {
            (Some(d), Some(c)) => c
                .assignees
                .iter()
                .filter(|p| {
                    d.summary
                        .assignees
                        .iter()
                        .any(|a| a.login.eq_ignore_ascii_case(&p.actor.login))
                })
                .map(|p| p.id.clone())
                .collect(),
            _ => vec![],
        };
        if !next.iter().any(|n| n == id) {
            next.push(id.to_owned());
        }
        self.issue_update(
            key,
            "assignees",
            Update {
                assignees: Some(next),
                ..Update::default()
            },
        );
    }

    /// Links the issue to a thread, or takes the link back.
    pub(crate) fn issue_link_thread(&mut self, key: &str, thread: ThreadId, unlink: bool) {
        let Some(d) = self.issue_view(key).and_then(|v| v.detail.clone()) else {
            return;
        };
        let identity = ochre_core::issue_identity(
            &d.summary.tracker,
            &d.summary.host,
            &d.summary.scope,
            &d.summary.key,
        );
        let link = ochre_core::IssueLink {
            tracker: d.summary.tracker.clone(),
            host: d.summary.host.clone(),
            scope: d.summary.scope.clone(),
            key: d.summary.key.clone(),
            project_id: ochre_core::ProjectId::from(d.project_id.as_str()),
            url: d.summary.url.clone(),
            source: "manual".into(),
            linked_at: 0,
            display_key: d.summary.display_key.clone(),
            title: d.summary.title.clone(),
        };
        self.issues.link_picker = None;
        let api = self.issue_api();
        let action = if unlink { "unlink" } else { "link" };
        self.act(key, action, async move {
            let done = if unlink {
                api.unlink_thread(&thread, &identity).await
            } else {
                api.link_thread(&thread, link).await
            };
            done.map_err(|detail| IssueError::Operation {
                operation: "link".into(),
                detail,
                reason: None,
                retry_at: None,
            })
        });
    }

    /// The thread view re-reads its links (the thread's own copy changed).
    fn refresh_thread_after_link(&mut self) {
        if let Some(id) = self.selected.clone() {
            self.thread = self.read_view(&id);
        }
    }

    /// An issue link opens in the app when a project here holds its repository or team (T3's
    /// `useOpenIssueLink`); Ctrl and middle clicks never come here. From a thread it is a tab of
    /// the right panel; elsewhere it is selected on the issues page.
    pub(crate) fn open_issue_link(&mut self, url: &str, force_system: bool, _tx: &mut Tx) {
        let preferred = self
            .selected
            .as_ref()
            .and_then(|t| Some(self.summary_of(t)?.thread.project_id.clone()));
        let (client, link) = (self.client.clone(), url.to_owned());
        let params = ochre_wire::issues::service::LinkTargetParams {
            url: url.to_owned(),
            preferred,
        };
        // The host decides; a link it does not know opens like any other.
        self.ask_while_here(
            async move {
                client
                    .call::<ochre_wire::method::IssueLinkTarget>(params)
                    .await
                    .ok()
                    .and_then(|t| t.resolved)
            },
            move |state, tx, target| match target {
                Some(target) => {
                    let r = Ref {
                        project_id: target.project_id,
                        tracker: target.tracker,
                        host: Some(target.host),
                        scope: target.scope,
                        key: target.key,
                    };
                    state.open_issue_ref(r);
                }
                None => state.open_link_elsewhere(&link, force_system, tx),
            },
        );
    }

    pub(crate) fn open_issue_ref(&mut self, r: Ref) {
        if self.selected.is_some() && !self.issues.open {
            let key = key_of_ref(&r);
            self.issues.refs.insert(key.clone(), r.clone());
            let known = self.issues.details.contains_key(&key);
            let view = self.issues.details.entry(key.clone()).or_default();
            view.r = Some(r);
            if !known {
                self.load_issue_detail(&key);
            }
            self.show_tab(crate::files::Tab::Issue(key));
            return;
        }
        if !self.issues.open {
            self.open_issues();
        }
        self.open_issue(r);
    }

    /// The linked issues' states, read for a thread's row and details card; each read at most
    /// once a minute.
    pub(crate) fn issue_linked_tick(&mut self, clock: f64, tx: &mut Tx) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        let links = self.thread_issue_links(&thread);
        if links.is_empty() {
            return;
        }
        crate::app::wake_every(clock, &mut self.issues.linked_next, 15.0, tx);
        for link in links {
            let identity = link.identity();
            let fresh = self
                .issues
                .linked
                .get(&identity)
                .is_some_and(|l| clock - l.at < 60.0);
            if fresh || self.issues.linked_pending.contains(&identity) {
                continue;
            }
            self.issues.linked_pending.insert(identity.clone());
            let r = Ref {
                project_id: link.project_id.clone(),
                tracker: link.tracker.clone(),
                host: Some(link.host.clone()),
                scope: link.scope.clone(),
                key: link.key.clone(),
            };
            let api = self.issue_api();
            self.spawn_message(async move {
                let result = api.detail(r).await.map(Box::new);
                Incoming::Issue(Box::new(Reply::Linked { identity, result }))
            });
        }
    }
}

// ---- Rendering ----

/// The words of an event (T3's `issueEventSentence`).
pub(crate) fn event_sentence(e: &Event) -> String {
    let detail = e.detail.as_deref();
    match (e.kind.as_str(), detail) {
        ("closed", Some(d)) => t!(
            "closed this as {reason}",
            reason = d.replace(['-', '_'], " ").to_lowercase()
        ),
        ("closed", None) => t!("closed this"),
        ("reopened", _) => t!("reopened this"),
        ("labeled", Some(d)) => t!("added the {label} label", label = d),
        ("labeled", None) => t!("added a label"),
        ("unlabeled", Some(d)) => t!("removed the {label} label", label = d),
        ("unlabeled", None) => t!("removed a label"),
        ("assigned", Some(d)) => t!("assigned {person}", person = d),
        ("assigned", None) => t!("assigned someone"),
        ("unassigned", Some(d)) => t!("unassigned {person}", person = d),
        ("unassigned", None) => t!("unassigned someone"),
        ("renamed", Some(d)) => t!("renamed this to “{title}”", title = d),
        ("renamed", None) => t!("renamed this"),
        ("referenced", Some(d)) => t!("referenced this from {source}", source = d),
        ("referenced", None) => t!("referenced this"),
        ("state-changed", Some(d)) => t!("moved this to {state}", state = d),
        _ => t!("changed the state"),
    }
}

/// What the viewer may do here (T3's `issueWriteAccess`).
pub(crate) struct Access {
    pub(crate) blocked: Option<String>,
    pub(crate) comment: bool,
    pub(crate) edit: bool,
    pub(crate) labels: bool,
    pub(crate) assignees: bool,
    pub(crate) states: Vec<ochre_wire::issues::State>,
}

/// Whether the tracker's text holds GitHub's `:alias:` emoji: the source-control hosts'.
fn emoji_issues(d: &Detail) -> bool {
    matches!(d.summary.tracker.as_str(), "github" | "gitlab" | "forgejo")
}

pub(crate) fn write_access(d: &Detail) -> Access {
    let blocked = (!d.writable)
        .then(|| t!("This issue is outside every project's own scope, so it is read-only here."));
    let may = |capability: bool, permission: bool| blocked.is_none() && capability && permission;
    Access {
        comment: may(d.capabilities.comment, d.viewer_permissions.comment),
        edit: may(d.capabilities.edit, d.viewer_permissions.edit),
        labels: may(d.capabilities.labels, d.viewer_permissions.labels),
        assignees: may(d.capabilities.assignees, d.viewer_permissions.assignees),
        states: if may(true, d.viewer_permissions.set_state) {
            d.states
                .iter()
                .filter(|s| s.name != d.summary.state.name)
                .cloned()
                .collect()
        } else {
            vec![]
        },
        blocked,
    }
}

fn open_detail_menu(key: String, menu: DetailMenu) -> impl Fn(&mut AppState) + 'static {
    move |state: &mut AppState| {
        let Some(view) = state.issue_view_mut(&key) else {
            return;
        };
        view.menu = if view.menu == menu {
            DetailMenu::None
        } else {
            menu
        };
        if matches!(menu, DetailMenu::Labels | DetailMenu::Assignees) {
            state.load_issue_candidates(&key);
        }
    }
}

fn close_detail_menu(key: String) -> impl Fn(&mut AppState) + 'static {
    move |state: &mut AppState| {
        if let Some(view) = state.issue_view_mut(&key) {
            view.menu = DetailMenu::None;
        }
    }
}

fn chip_button(key: String, icon: &'static rune::Icon, label: String, kit: &Kit) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(22.0), tap(22.0))
        .center()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .child(glyph(icon, 13.0, kit.c.icon_muted))
}

/// The detail of one issue: header, meta, description, linked pull requests, activity and the
/// composer. `in_thread` is a tab of a thread's panel, where the link button acts on that thread.
pub(crate) fn detail_body(
    state: &AppState,
    key: &str,
    in_thread: bool,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let Some(view) = state.issue_view(key) else {
        return el();
    };
    let Some(detail) = view.detail.as_deref() else {
        return match &view.load {
            Load::Failed(error) => col()
                .key("issue-detail-failed")
                .w_full()
                .py(48.0)
                .px(24.0)
                .gap(8.0)
                .center()
                .child(
                    text(t!("Could not load this issue"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(error.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap()
                        .max_w(420.0),
                )
                .child({
                    let k = key.to_owned();
                    Button::new(jsx!("Retry"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| state.load_issue_detail(&k))
                        .build(kit)
                        .key("issue-detail-retry")
                }),
            _ => col()
                .key("issue-detail-ghost")
                .w_full()
                .padding(20.0)
                .gap(10.0)
                .child(el().h(14.0).w(260.0).radius(4.0).fill(kit.c.layer_02))
                .child(el().h(10.0).w(180.0).radius(4.0).fill(kit.c.layer_01))
                .child(el().h(80.0).w_full().radius(4.0).fill(kit.c.layer_01)),
        };
    };
    let access = write_access(detail);
    let s = &detail.summary;
    let now = crate::app::now_ms();

    // Header: state, key, open on the tracker, refresh.
    let k_state = key.to_owned();
    let state_trigger = row()
        .key("issue-state-trigger")
        .role("button")
        .label(t!("Issue state, {state}", state = s.state.name.as_str()))
        .focusable(true)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .hover(kit.c.hover)
        .child(state_glyph(&s.state, 14.0))
        .child(
            text(s.state.name.clone())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .children(
            (!access.states.is_empty())
                .then(|| glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint)),
        )
        .on_press(open_detail_menu(k_state.clone(), DetailMenu::State));
    let state_el = if access.states.is_empty() {
        state_trigger
    } else {
        let mut menu = Menu::new("issue-state")
            .label(t!("Issue state, {state}", state = s.state.name.as_str()))
            .trigger(state_trigger)
            .open(view.menu == DetailMenu::State)
            .on_close(close_detail_menu(key.to_owned()));
        for (i, next) in access.states.iter().enumerate() {
            let (k, name) = (key.to_owned(), next.name.clone());
            menu = menu.item(
                MenuItem::new(next.name.clone())
                    .key(format!("issue-state-{i}"))
                    .on_select(move |state: &mut AppState| {
                        if let Some(v) = state.issue_view_mut(&k) {
                            v.menu = DetailMenu::None;
                        }
                        state.issue_set_state_to(&k, name.clone());
                    }),
            );
        }
        menu.build(kit, overlays)
    };
    let url = s.url.clone();
    let (k_refresh, k_link) = (key.to_owned(), key.to_owned());
    let tracker = tracker_name(&s.tracker);
    let mut head = row()
        .w_full()
        .h(48.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(state_el)
        .child(
            text(s.display_key.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(
            text(format!("{tracker} · {}", s.scope))
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .children(
            view.busy
                .is_some()
                .then(|| text("…").font(kit.ty.small).color(kit.c.text_faint)),
        );
    head = head
        .child(
            crate::pr_page::icon_button(
                "issue-open-external",
                &icons::EXTERNAL_LINK,
                &t!(
                    "Open {issue} on {provider}",
                    issue = s.display_key.as_str(),
                    provider = tracker.as_str()
                ),
                kit,
                |_| {},
            )
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_host_url(&url, tx);
            }),
        )
        .child(crate::pr_page::icon_button(
            "issue-refresh",
            &icons::REFRESH,
            &t!("Refresh issue"),
            kit,
            move |state| state.load_issue_detail(&k_refresh),
        ));
    // Link to a thread, or take the link back (T3's `IssueThreadLinks`).
    let thread_here = in_thread.then(|| state.selected.clone()).flatten();
    let identity = ochre_core::issue_identity(&s.tracker, &s.host, &s.scope, &s.key);
    let linked_here = thread_here.as_ref().is_some_and(|t| {
        state
            .thread_issue_links(t)
            .iter()
            .any(|x| x.identity() == identity)
    });
    if access.blocked.is_none() || !detail.writable {
        let label = if linked_here {
            jsx!("Unlink from this thread")
        } else if thread_here.is_some() {
            jsx!("Link to this thread")
        } else {
            t!("Link to thread")
        };
        let icon: &'static rune::Icon = if linked_here {
            &icons::UNLINK_2
        } else {
            &icons::LINK_2
        };
        head = head.child(crate::pr_page::icon_button(
            "issue-link-thread",
            icon,
            &label,
            kit,
            move |state| match thread_here.clone() {
                Some(t) => state.issue_link_thread(&k_link, t, linked_here),
                None => state.issues.link_picker = Some(k_link.clone()),
            },
        ));
    }

    // Title.
    let title_el = match &view.title {
        Some(edit) => {
            let (k1, k2) = (key.to_owned(), key.to_owned());
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(edit)
                        .label(t!("Issue title"))
                        .width(None)
                        .on_edit({
                            let k = key.to_owned();
                            move |state: &mut AppState| {
                                state
                                    .issues
                                    .details
                                    .get_mut(&k)
                                    .expect("issue view")
                                    .title
                                    .get_or_insert_with(TextEdit::default)
                            }
                        })
                        .on_submit(move |state: &mut AppState, _| state.issue_save_title(&k1))
                        .on_key(|state: &mut AppState, event, _| {
                            if matches!(event.key, rune::Key::Escape)
                                && let Some(k) = state.issues.selected.clone()
                                && let Some(v) = state.issue_view_mut(&k)
                            {
                                v.title = None;
                                return true;
                            }
                            false
                        })
                        .build(kit)
                        .key("issue-title-input")
                        .grow(1.0),
                )
                .child(
                    Button::new(jsx!("Save"))
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| state.issue_save_title(&k2))
                        .build(kit)
                        .key("issue-title-save"),
                )
                .child({
                    let k = key.to_owned();
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| {
                            if let Some(v) = state.issue_view_mut(&k) {
                                v.title = None;
                            }
                        })
                        .build(kit)
                        .key("issue-title-cancel")
                })
        }
        None => {
            let (k, current) = (key.to_owned(), s.title.clone());
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(s.title.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children(access.edit.then(|| {
                    chip_button(
                        "issue-title-edit".into(),
                        &icons::PENCIL,
                        t!("Edit title"),
                        kit,
                    )
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        let mut edit = TextEdit::default();
                        edit.replace_text(&current);
                        if let Some(v) = state.issue_view_mut(&k) {
                            v.title = Some(edit);
                        }
                        tx.focus_when_shown("issue-title-input", true);
                    })
                }))
        }
    };

    // Who and when.
    let mut byline = row().w_full().gap(8.0).center_y().wrap();
    if let Some(a) = &s.author {
        byline = byline.child(avatar(&a.login, 16.0, kit)).child(
            text(a.login.clone())
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        );
    }
    byline = byline.child(
        text(t!(
            "opened {when}",
            when = crate::diff_sources::relative_time(&s.created_at, now)
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted),
    );
    if let Some(closed) = &s.closed_at {
        byline = byline.child(
            text(t!(
                "closed {when}",
                when = crate::diff_sources::relative_time(closed, now)
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
    }
    if !detail.writable {
        byline = byline.child(
            text(jsx!("Read-only"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }

    let labels_row = labels_row(state, key, view, detail, &access, kit, overlays);
    let assignees_row = assignees_row(state, key, view, detail, &access, kit, overlays);

    // Description.
    let description = match &view.body {
        Some(edit) => {
            let (k1, k2, k3) = (key.to_owned(), key.to_owned(), key.to_owned());
            col()
                .w_full()
                .gap(6.0)
                .child(
                    TextArea::new(edit)
                        .label(t!("Description"))
                        .width(None)
                        .auto_grow(4, 14)
                        .on_edit(move |state: &mut AppState| {
                            state
                                .issues
                                .details
                                .get_mut(&k1)
                                .expect("issue view")
                                .body
                                .get_or_insert_with(TextEdit::default)
                        })
                        .build(kit)
                        .key("issue-body-input"),
                )
                .child(
                    row()
                        .gap(6.0)
                        .justify_end()
                        .child(
                            Button::new(jsx!("Cancel"))
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |state: &mut AppState| {
                                    if let Some(v) = state.issue_view_mut(&k2) {
                                        v.body = None;
                                    }
                                })
                                .build(kit)
                                .key("issue-body-cancel"),
                        )
                        .child(
                            Button::new(jsx!("Save"))
                                .control_size(ControlSize::Small)
                                .on_press(move |state: &mut AppState| state.issue_save_body(&k3))
                                .build(kit)
                                .key("issue-body-save"),
                        ),
                )
        }
        None => col()
            .w_full()
            .gap(8.0)
            .child(crate::pr_tabs::markdown(
                &if detail.body.trim().is_empty() {
                    t!("_No description provided._")
                } else {
                    detail.body.clone()
                },
                emoji_issues(detail),
                kit,
            ))
            .children(reaction_bar(
                key,
                view,
                detail,
                "",
                detail.reactions.as_deref(),
                kit,
                overlays,
            )),
    };
    let edit_body = access.edit.then(|| {
        let (k, current) = (key.to_owned(), detail.body.clone());
        chip_button(
            "issue-body-edit".into(),
            &icons::PENCIL,
            t!("Edit description"),
            kit,
        )
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let mut edit = TextEdit::default();
            edit.replace_text(&current);
            if let Some(v) = state.issue_view_mut(&k) {
                v.body = Some(edit);
            }
            tx.focus_when_shown("issue-body-input", true);
        })
    });

    let mut scroll = col()
        .key("issue-detail-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .px(16.0)
                .pt(14.0)
                .pb(6.0)
                .gap(8.0)
                .child(title_el)
                .child(byline),
        )
        .child(
            col()
                .w_full()
                .px(16.0)
                .py(6.0)
                .gap(8.0)
                .child(labels_row)
                .child(assignees_row),
        )
        .child(section(
            t!("Description"),
            "issue-description",
            edit_body,
            description,
            kit,
        ));

    if !detail.linked_pull_requests.is_empty() {
        let mut list = col().w_full().gap(4.0);
        for pr in &detail.linked_pull_requests {
            let url = pr.url.clone();
            let (icon, color) = match pr.state.as_str() {
                "merged" => (&icons::GIT_MERGE, crate::theme::color("#c4b5fd")),
                "closed" => (&icons::GIT_PR_CLOSED, crate::theme::color("#fca5a5")),
                _ if pr.is_draft => (&icons::GIT_PR_DRAFT, crate::theme::color("#9ca3af")),
                _ => (&icons::GIT_PR, crate::theme::color("#6ee7b7")),
            };
            list = list.child(
                row()
                    .key(format!("issue-pr-{}", pr.url))
                    .role("link")
                    .label(pr.title.clone())
                    .focusable(true)
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.open_link(&url, false, tx)
                    })
                    .child(glyph(icon, 14.0, color))
                    .child(
                        text(format!("{}#{}", pr.repository, pr.number))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    )
                    .child(
                        text(pr.title.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_base)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .children(pr.closes_issue.then(|| {
                        text(jsx!("Closes this issue"))
                            .font(kit.ty.small)
                            .color(kit.c.text_faint)
                    })),
            );
        }
        scroll = scroll.child(section(
            t!("Linked pull requests"),
            "issue-linked-prs",
            None,
            list,
            kit,
        ));
    }

    if !view.linked_threads.is_empty() {
        let mut list = col().w_full().gap(2.0);
        for th in &view.linked_threads {
            let id = th.id.clone();
            list = list.child(
                row()
                    .key(format!("issue-thread-{}", th.id))
                    .role("button")
                    .label(th.title.clone())
                    .focusable(true)
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.close_issues_page();
                        state.select_thread(id.clone(), tx);
                    })
                    .child(glyph(&icons::MESSAGE, 13.0, kit.c.icon_muted))
                    .child(
                        text(if th.title.is_empty() {
                            th.id.to_string()
                        } else {
                            th.title.clone()
                        })
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                    ),
            );
        }
        scroll = scroll.child(section(
            t!(
                "{count, plural, one {Linked from {count} thread} other {Linked from {count} threads}}",
                count = view.linked_threads.len()
            ),
            "issue-linked-threads",
            None,
            list,
            kit,
        ));
    }

    people_dialog(key, view, kit, overlays);
    scroll = scroll.child(activity(key, view, detail, kit, overlays));
    let scroll = scroll.scroll_bar(kit);

    col()
        .key(format!("issue-detail-{key}"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(head)
        .children(match &view.load {
            Load::Failed(error) => {
                let k = key.to_owned();
                Some(
                    row()
                        .key("issue-refresh-failed")
                        .w_full()
                        .px(16.0)
                        .py(8.0)
                        .gap(8.0)
                        .center_y()
                        .fill(kit.c.warning.bg)
                        .child(
                            text(format!("{} {error}", t!("Could not refresh this issue")))
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .wrap()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(
                            Button::new(jsx!("Retry"))
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |state: &mut AppState| state.load_issue_detail(&k))
                                .build(kit)
                                .key("issue-refresh-retry"),
                        ),
                )
            }
            _ => None,
        })
        .child(scroll)
        .child(composer(state, key, view, detail, &access, kit, overlays))
}

/// The people search of the assignee picker (T3's author search, for assignees).
fn people_dialog(key: &str, view: &DetailView, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(search) = view.assignee_search.as_deref() else {
        return;
    };
    let (k1, k2, k3) = (key.to_owned(), key.to_owned(), key.to_owned());
    let mut body = col().w_full().px(16.0).pb(8.0).gap(6.0).child(
        TextInput::new(&search.query)
            .label(t!("Search people…"))
            .placeholder(t!("Search people…"))
            .width(None)
            .on_edit(move |state: &mut AppState| {
                &mut state
                    .issues
                    .details
                    .get_mut(&k1)
                    .expect("issue view")
                    .assignee_search
                    .get_or_insert_with(Box::default)
                    .query
            })
            .on_submit(move |state: &mut AppState, _| state.issue_search_people(&k2))
            .build(kit)
            .key("issue-people-query"),
    );
    if let Some(error) = &search.error {
        body = body.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    } else if search.loading {
        body = body.child(
            text(t!("Loading…"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    } else if search.searched && search.results.is_empty() {
        body = body.child(
            text(t!("No matching people"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for (i, person) in search.results.iter().enumerate() {
        let (k, id) = (key.to_owned(), person.id.clone());
        let label = person
            .actor
            .name
            .clone()
            .filter(|n| !n.is_empty() && *n != person.actor.login)
            .map_or_else(
                || person.actor.login.clone(),
                |n| format!("{n} ({})", person.actor.login),
            );
        body = body.child(
            row()
                .key(format!("issue-people-result-{i}"))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.issue_assign_found(&k, &id))
                .child(text(label).font(kit.ty.small).color(kit.c.text_base)),
        );
    }
    Dialog::new("issue-people-dialog", t!("Assignees"))
        .width(380.0)
        .fit()
        .open(true)
        .on_close(move |state: &mut AppState| {
            if let Some(v) = state.issue_view_mut(&k3) {
                v.assignee_search = None;
            }
        })
        .child(body)
        .build(kit, overlays);
}

fn labels_row(
    _state: &AppState,
    key: &str,
    view: &DetailView,
    d: &Detail,
    access: &Access,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let mut chips = row().gap(6.0).center_y().wrap();
    if d.summary.labels.is_empty() {
        chips = chips.child(
            text(t!("None", context = "no labels"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for label in &d.summary.labels {
        chips = chips.child(crate::pr_page::label_chip(
            &ochre_wire::pr_page::Label {
                name: label.name.clone(),
                color: label
                    .color
                    .clone()
                    .map(|c| c.trim_start_matches('#').to_owned()),
            },
            kit,
        ));
    }
    if d.capabilities.labels {
        let trigger = chip_button("issue-labels-edit".into(), &icons::PLUS, t!("Labels"), kit)
            .on_press(open_detail_menu(key.to_owned(), DetailMenu::Labels));
        let mut menu = Menu::new("issue-labels")
            .label(t!("Labels"))
            .trigger(trigger)
            .open(view.menu == DetailMenu::Labels)
            .on_close(close_detail_menu(key.to_owned()))
            .min_width(200.0);
        if !access.labels {
            menu =
                menu.item(
                    MenuItem::new(access.blocked.clone().unwrap_or_else(|| {
                        t!("Changing labels needs triage access on this tracker.")
                    }))
                    .key("issue-labels-blocked")
                    .on_select(|_: &mut AppState| {}),
                );
        } else if view.candidates_loading && view.candidates.is_none() {
            menu = menu.item(MenuItem::new(t!("Loading…")).key("issue-labels-loading"));
        } else if let Some(c) = &view.candidates {
            if c.labels.is_empty() {
                menu = menu.item(MenuItem::new(t!("No labels found")).key("issue-labels-none"));
            }
            for (i, label) in c.labels.iter().enumerate() {
                let on = d
                    .summary
                    .labels
                    .iter()
                    .any(|l| l.name.eq_ignore_ascii_case(&label.name));
                let (k, name) = (key.to_owned(), label.name.clone());
                let current: Vec<String> =
                    d.summary.labels.iter().map(|l| l.name.clone()).collect();
                menu = menu.item(
                    MenuItem::new(label.name.clone())
                        .key(format!("issue-label-{i}"))
                        .checked(on)
                        .on_select(move |state: &mut AppState| {
                            if let Some(v) = state.issue_view_mut(&k) {
                                v.menu = DetailMenu::None;
                            }
                            let mut next = current.clone();
                            if let Some(at) =
                                next.iter().position(|n| n.eq_ignore_ascii_case(&name))
                            {
                                next.remove(at);
                            } else {
                                next.push(name.clone());
                            }
                            state.issue_update(
                                &k,
                                "labels",
                                Update {
                                    labels: Some(next),
                                    ..Update::default()
                                },
                            );
                        }),
                );
            }
            if c.truncated {
                menu = menu.item(
                    MenuItem::new(t!("More labels exist than are listed here."))
                        .key("issue-labels-more"),
                );
            }
        } else {
            menu = menu
                .item(MenuItem::new(t!("The labels could not be read")).key("issue-labels-err"));
        }
        chips = chips.child(menu.build(kit, overlays));
    }
    meta_row(&icons::PIN, jsx!("Labels"), chips, kit)
}

fn assignees_row(
    _state: &AppState,
    key: &str,
    view: &DetailView,
    d: &Detail,
    access: &Access,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let mut people = row().gap(6.0).center_y().wrap();
    if d.summary.assignees.is_empty() {
        people = people.child(
            text(t!("None", context = "no assignees"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for a in &d.summary.assignees {
        people = people.child(
            row()
                .gap(4.0)
                .center_y()
                .child(avatar(&a.login, 16.0, kit))
                .child(
                    text(
                        a.name
                            .clone()
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| a.login.clone()),
                    )
                    .font(kit.ty.small)
                    .color(kit.c.text_base),
                ),
        );
    }
    if d.capabilities.assignees {
        let trigger = chip_button(
            "issue-assignees-edit".into(),
            &icons::PLUS,
            t!("Assignees"),
            kit,
        )
        .on_press(open_detail_menu(key.to_owned(), DetailMenu::Assignees));
        let mut menu = Menu::new("issue-assignees")
            .label(t!("Assignees"))
            .trigger(trigger)
            .open(view.menu == DetailMenu::Assignees)
            .on_close(close_detail_menu(key.to_owned()))
            .min_width(200.0);
        if !access.assignees {
            menu = menu.item(
                MenuItem::new(access.blocked.clone().unwrap_or_else(|| {
                    t!("Changing assignees needs triage access on this tracker.")
                }))
                .key("issue-assignees-blocked")
                .on_select(|_: &mut AppState| {}),
            );
        } else if view.candidates_loading && view.candidates.is_none() {
            menu = menu.item(MenuItem::new(t!("Loading…")).key("issue-assignees-loading"));
        } else if let Some(c) = &view.candidates {
            if c.assignees.is_empty() {
                menu = menu.item(
                    MenuItem::new(t!("Nobody can be assigned here.")).key("issue-assignees-none"),
                );
            }
            for (i, person) in c.assignees.iter().enumerate() {
                let on = d
                    .summary
                    .assignees
                    .iter()
                    .any(|a| a.login.eq_ignore_ascii_case(&person.actor.login));
                let (k, id, login) = (
                    key.to_owned(),
                    person.id.clone(),
                    person.actor.login.clone(),
                );
                // Writes name people as the tracker addresses them: GitHub by login, the
                // others by their own id; the issue's assignees are known by login.
                let current: Vec<String> = c
                    .assignees
                    .iter()
                    .filter(|p| {
                        d.summary
                            .assignees
                            .iter()
                            .any(|a| a.login.eq_ignore_ascii_case(&p.actor.login))
                    })
                    .map(|p| p.id.clone())
                    .collect();
                menu = menu.item(
                    MenuItem::new(
                        person
                            .actor
                            .name
                            .clone()
                            .filter(|n| !n.is_empty() && *n != person.actor.login)
                            .map_or_else(
                                || person.actor.login.clone(),
                                |n| format!("{n} ({})", person.actor.login),
                            ),
                    )
                    .key(format!("issue-assignee-{i}"))
                    .checked(on)
                    .on_select(move |state: &mut AppState| {
                        if let Some(v) = state.issue_view_mut(&k) {
                            v.menu = DetailMenu::None;
                        }
                        let mut next = current.clone();
                        if on {
                            next.retain(|n| *n != id);
                        } else {
                            next.push(id.clone());
                        }
                        let _ = &login;
                        state.issue_update(
                            &k,
                            "assignees",
                            Update {
                                assignees: Some(next),
                                ..Update::default()
                            },
                        );
                    }),
                );
            }
            if c.assignee_search {
                let k = key.to_owned();
                menu = menu.item(
                    MenuItem::new(t!("Search people…"))
                        .key("issue-assignees-search")
                        .icon(&icons::SEARCH)
                        .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                            if let Some(v) = state.issue_view_mut(&k) {
                                v.menu = DetailMenu::None;
                                v.assignee_search = Some(Box::default());
                            }
                            tx.focus("issue-people-query", true);
                        }),
                );
            } else if c.truncated {
                menu = menu.item(
                    MenuItem::new(t!("More people exist than are listed here."))
                        .key("issue-assignees-more"),
                );
            }
        } else {
            menu = menu
                .item(MenuItem::new(t!("The people could not be read")).key("issue-assignees-err"));
        }
        people = people.child(menu.build(kit, overlays));
    }
    meta_row(&icons::EYE, jsx!("Assignees"), people, kit)
}

enum Item<'a> {
    Comment(&'a Comment),
    Event(&'a Event),
}

fn time_of(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso).map_or(0, |d| d.timestamp_millis())
}

/// The reaction bar of the description (`subject` empty) or a comment: only where the tracker has
/// reactions; the picker only for someone who may comment.
fn reaction_bar(
    key: &str,
    view: &DetailView,
    d: &Detail,
    subject: &str,
    shown: Option<&[ochre_wire::github_pr::Reaction]>,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Option<El> {
    let shown = shown.filter(|_| d.capabilities.reactions)?;
    let may = write_access(d).comment;
    let (k, sub) = (key.to_owned(), subject.to_owned());
    let react: crate::pr_reactions::React =
        std::sync::Arc::new(move |state, content, on| state.issue_react(&k, &sub, content, on));
    let (k, sub) = (key.to_owned(), subject.to_owned());
    let toggle: crate::pr_reactions::Toggle = std::sync::Arc::new(move |state| {
        if let Some(v) = state.issue_view_mut(&k) {
            v.react_menu = if v.react_menu.as_deref() == Some(&sub) {
                None
            } else {
                Some(sub.clone())
            };
        }
    });
    let k = key.to_owned();
    let close: crate::pr_reactions::Toggle = std::sync::Arc::new(move |state| {
        if let Some(v) = state.issue_view_mut(&k) {
            v.react_menu = None;
        }
    });
    crate::pr_reactions::pills(
        &crate::pr_reactions::Pills {
            prefix: "issue",
            shown,
            subject,
            open: view.react_menu.as_deref() == Some(subject),
            react,
            toggle,
            close,
        },
        may.then_some(overlays),
        kit,
    )
}

fn activity(key: &str, view: &DetailView, d: &Detail, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let emoji = emoji_issues(d);
    let mut items: Vec<(i64, Item)> = view
        .older
        .iter()
        .chain(&d.comments)
        .map(|c| (time_of(&c.created_at), Item::Comment(c)))
        .chain(
            d.events
                .iter()
                .map(|e| (time_of(&e.created_at), Item::Event(e))),
        )
        .collect();
    items.sort_by_key(|(at, _)| *at);
    let mut list = col().w_full().gap(8.0);
    if view.older_cursor.is_some() {
        let k = key.to_owned();
        list = list.child(
            Button::new(if view.older_loading {
                jsx!("Loading…")
            } else {
                jsx!("Load older comments")
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(view.older_loading)
            .on_press(move |state: &mut AppState| state.load_older_comments(&k))
            .build(kit)
            .key("issue-older-comments"),
        );
    }
    if items.is_empty() {
        list = list.child(
            text(jsx!("Nothing has happened here yet."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for (_, item) in items {
        list = list.child(match item {
            Item::Comment(c) => {
                let login = actor_name(c.author.as_ref().map(|a| a.login.as_str()));
                let badge = c.internal.then(|| {
                    text(t!("Internal note"))
                        .font(kit.ty.small)
                        .color(kit.c.warning.fg)
                });
                let mut inner = vec![comment_head(&login, rel(&c.created_at), badge, kit)];
                if !c.body.trim().is_empty() {
                    inner.push(crate::pr_tabs::markdown(&c.body, emoji, kit));
                }
                inner.extend(reaction_bar(
                    key,
                    view,
                    d,
                    &c.id,
                    c.reactions.as_deref(),
                    kit,
                    overlays,
                ));
                card(inner, format!("issue-comment-{}", c.id), kit)
            }
            Item::Event(e) => {
                let login = actor_name(e.actor.as_ref().map(|a| a.login.as_str()));
                let sentence = event_sentence(e);
                let mut line = row()
                    .key(format!("issue-event-{}", e.id))
                    .w_full()
                    .px(4.0)
                    .gap(6.0)
                    .center_y()
                    .child(glyph(&icons::CIRCLE_DOT, 10.0, kit.c.icon_faint))
                    .child(
                        text(format!("{login} {sentence}"))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .wrap()
                            .shrink()
                            .min_w(0.0),
                    );
                if let Some(r) = &e.reference {
                    let url = r.url.clone();
                    line = line.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.open_link(&url, false, tx)
                    });
                }
                line.child(el().grow(1.0)).child(
                    text(rel(&e.created_at))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                )
            }
        });
    }
    section(
        if d.summary.comment_count > 0 {
            t!("Activity ({count})", count = d.summary.comment_count)
        } else {
            t!("Activity")
        },
        "issue-activity",
        None,
        list,
        kit,
    )
}

/// The comment composer (T3's `IssueCommentComposer`): a text box, the audience on a tracker
/// with customers, and the send button.
fn composer(
    state: &AppState,
    key: &str,
    view: &DetailView,
    d: &Detail,
    access: &Access,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let blocked = if access.comment {
        None
    } else {
        Some(
            access
                .blocked
                .clone()
                .unwrap_or_else(|| t!("You cannot comment here.")),
        )
    };
    let empty = view.comment.text.trim().is_empty();
    let k_edit = key.to_owned();
    let k_send = key.to_owned();
    let mut controls = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .children(crate::voice_pill::controls(
            state,
            kit,
            &crate::voice_ui::Target::IssueComment(key.to_owned()),
        ))
        .child(el().grow(1.0));
    if d.comment_audiences {
        let trigger = row()
            .key("issue-audience-trigger")
            .role("button")
            .label(if view.public {
                t!("Reply to customer")
            } else {
                t!("Internal note")
            })
            .focusable(true)
            .h(tap(26.0))
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .child(
                text(if view.public {
                    t!("Reply to customer")
                } else {
                    t!("Internal note")
                })
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            )
            .child(glyph(&icons::CHEVRON_DOWN, 11.0, kit.c.icon_faint))
            .on_press(open_detail_menu(key.to_owned(), DetailMenu::Audience));
        let (ka, kb) = (key.to_owned(), key.to_owned());
        let menu = Menu::new("issue-audience")
            .label(t!("Internal note"))
            .trigger(trigger)
            .open(view.menu == DetailMenu::Audience)
            .on_close(close_detail_menu(key.to_owned()))
            .item(
                MenuItem::new(t!("Internal note"))
                    .key("issue-audience-internal")
                    .checked(!view.public)
                    .on_select(move |state: &mut AppState| {
                        if let Some(v) = state.issue_view_mut(&ka) {
                            v.public = false;
                            v.menu = DetailMenu::None;
                        }
                    }),
            )
            .item(
                MenuItem::new(t!("Reply to customer"))
                    .key("issue-audience-public")
                    .checked(view.public)
                    .on_select(move |state: &mut AppState| {
                        if let Some(v) = state.issue_view_mut(&kb) {
                            v.public = true;
                            v.menu = DetailMenu::None;
                        }
                    }),
            );
        controls = controls.child(menu.build(kit, overlays));
    }
    controls = controls.child(
        Button::new(if view.posting {
            t!("Posting comment")
        } else {
            t!("Comment", context = "verb, posts the comment")
        })
        .control_size(ControlSize::Small)
        .disabled(empty || blocked.is_some() || view.posting)
        .on_press(move |state: &mut AppState| state.issue_post_comment(&k_send))
        .build(kit)
        .key("issue-comment-send"),
    );
    col()
        .key("issue-composer")
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            TextArea::new(&view.comment)
                .label(t!("Add a comment"))
                .placeholder(blocked.unwrap_or_else(|| t!("Leave a comment")))
                .width(None)
                .auto_grow(2, 8)
                .on_edit(move |state: &mut AppState| {
                    &mut state
                        .issues
                        .details
                        .get_mut(&k_edit)
                        .expect("issue view")
                        .comment
                })
                .build(kit)
                .key("issue-comment-input"),
        )
        .child(controls)
}

/// The "Link issue to a thread" dialog (T3's `ThreadLinkPicker`): the recent threads.
pub(crate) fn link_picker(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(key) = &state.issues.link_picker else {
        return;
    };
    let mut threads = state.read_threads(false);
    threads.sort_by_key(|s| std::cmp::Reverse(s.thread.updated_at));
    let identity = state
        .issue_view(key)
        .and_then(|v| v.detail.as_ref())
        .map(|d| {
            ochre_core::issue_identity(
                &d.summary.tracker,
                &d.summary.host,
                &d.summary.scope,
                &d.summary.key,
            )
        });
    let mut list = col()
        .w_full()
        .px(8.0)
        .gap(2.0)
        .max_h(360.0)
        .scroll(ScrollSpec::default());
    for summary in threads.iter().take(40) {
        let t = &summary.thread;
        let linked = identity
            .as_ref()
            .is_some_and(|i| t.issues.iter().any(|l| &l.identity() == i));
        let (k, id) = (key.clone(), t.id.clone());
        list = list.child(
            row()
                .key(format!("issue-pick-{}", t.id))
                .role("button")
                .label(t.title.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    state.issue_link_thread(&k, id.clone(), linked)
                })
                .child(glyph(
                    if linked {
                        &icons::UNLINK_2
                    } else {
                        &icons::LINK_2
                    },
                    13.0,
                    kit.c.icon_muted,
                ))
                .child(
                    text(if t.title.is_empty() {
                        t.id.to_string()
                    } else {
                        t.title.clone()
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
                ),
        );
    }
    Dialog::new("issue-link-dialog", t!("Link issue to a thread"))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.issues.link_picker = None)
        .child(list)
        .child(
            row().w_full().padding(16.0).justify_end().child(
                Button::new(jsx!("Cancel"))
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.issues.link_picker = None)
                    .build(kit)
                    .key("issue-link-cancel"),
            ),
        )
        .build(kit, overlays);
    let _ = (
        Color::TRANSPARENT,
        BTreeMap::<String, String>::new(),
        Category::Open,
    );
}

// ---- Linked issues on a thread (T3's `ThreadDetailsIssueRows`, the row layout's issues item) ----

fn linked_ref(l: &ochre_core::IssueLink) -> Ref {
    Ref {
        project_id: l.project_id.clone(),
        tracker: l.tracker.clone(),
        host: Some(l.host.clone()),
        scope: l.scope.clone(),
        key: l.key.clone(),
    }
}

/// The thread details card's rows for the issues linked to the open thread: the first, and the
/// rest behind a "more" toggle. `None` when none is linked.
pub(crate) fn linked_rows(state: &AppState, kit: &Kit) -> Option<El> {
    linked_rows_in("", false, state, kit)
}

/// The same rows under a key prefix; `all` lists every issue without the "more" toggle (the
/// Linked items tab).
pub(crate) fn linked_rows_in(scope: &str, all: bool, state: &AppState, kit: &Kit) -> Option<El> {
    let thread = &state.thread.as_ref()?.summary.thread;
    if thread.issues.is_empty() {
        return None;
    }
    let shown = if all || state.issues.linked_expanded {
        thread.issues.len()
    } else {
        1
    };
    let mut out = col().key(format!("{scope}details-issues")).w_full();
    for link in thread.issues.iter().take(shown) {
        let known = state.issues.linked.get(&link.identity());
        let r = linked_ref(link);
        let label = match known {
            Some(k) => t!(
                "Issue {key}: {title}, {state}",
                key = link.display_key.as_str(),
                title = link.title.as_str(),
                state = k.state.name.as_str()
            ),
            None => t!(
                "Issue {key}: {title}",
                key = link.display_key.as_str(),
                title = link.title.as_str()
            ),
        };
        let mut badges = row().gap(6.0).center_y();
        if let Some(k) = known {
            for a in k.assignees.iter().take(3) {
                badges = badges.child(avatar(a, 14.0, kit));
            }
            if k.comment_count > 0 {
                badges = badges.child(
                    row()
                        .gap(2.0)
                        .center_y()
                        .child(glyph(&icons::MESSAGE_CIRCLE, 11.0, kit.c.icon_faint))
                        .child(
                            text(k.comment_count.to_string())
                                .font(kit.ty.small)
                                .color(kit.c.text_faint),
                        ),
                );
            }
        }
        out = out.child(
            row()
                .key(format!("{scope}details-issue-{}", link.identity()))
                .role("link")
                .label(label.clone())
                .help(label)
                .focusable(true)
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .hover(kit.c.text_base.alpha(0.08))
                .on_press(move |state: &mut AppState| state.open_issue_ref(r.clone()))
                .child(match known {
                    Some(k) => state_glyph(&k.state, 14.0),
                    None => glyph(&icons::CIRCLE_DOT, 14.0, kit.c.text_muted),
                })
                .child(
                    text(link.display_key.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(
                    text(link.title.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(badges),
        );
    }
    let rest = thread.issues.len() - 1;
    if rest > 0 && !all {
        let expanded = state.issues.linked_expanded;
        out = out.child(
            row()
                .key(format!("{scope}details-issues-more"))
                .role("button")
                .label(if expanded {
                    t!("Show less")
                } else {
                    t!("{count} more", count = rest)
                })
                .focusable(true)
                .w_full()
                .h(tap(24.0))
                .px(10.0)
                .center_y()
                .hover(kit.c.text_base.alpha(0.08))
                .radius(8.0)
                .on_press(|state: &mut AppState| {
                    state.issues.linked_expanded = !state.issues.linked_expanded
                })
                .child(
                    text(if expanded {
                        t!("Show less")
                    } else {
                        t!("{count} more", count = rest)
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        );
    }
    Some(out)
}

/// The sidebar row's Linked issues item (T3's `issueBadge`): the first issue's state and key, or
/// how many are linked.
pub(crate) fn sidebar_badge(
    state: &AppState,
    owner: &crate::owner::Owner,
    thread: &ochre_core::Thread,
    secondary: Color,
    kit: &Kit,
) -> Option<El> {
    let first = thread.issues.first()?;
    let count = thread.issues.len();
    let known = state.issues.linked.get(&first.identity());
    let label = if count == 1 {
        match known {
            Some(k) => t!(
                "Issue {key}: {title}, {state}",
                key = first.display_key.as_str(),
                title = first.title.as_str(),
                state = k.state.name.as_str()
            ),
            None => t!(
                "Issue {key}: {title}",
                key = first.display_key.as_str(),
                title = first.title.as_str()
            ),
        }
    } else {
        t!(
            "{count, plural, one {{count} linked issue} other {{count} linked issues}}",
            count = count
        )
    };
    let id = thread.id.clone();
    let r = linked_ref(first);
    let shown = if count == 1 {
        first.display_key.trim_start_matches('#').to_owned()
    } else {
        format!("+{count}")
    };
    Some(
        row()
            .key(format!("thread-issues-{id}{}", crate::owner::tag(&owner.0)))
            .role("link")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .gap(3.0)
            .center_y()
            .on_press_tx(owner.tx(move |state, tx| {
                let (id, r) = (id.clone(), r.clone());
                state.in_window(tx, move |state, tx| {
                    state.select_thread(id, tx);
                    state.open_issue_ref(r);
                });
            }))
            .child(match known {
                Some(k) => state_glyph(&k.state, 12.0),
                None => glyph(&icons::CIRCLE_DOT, 12.0, secondary),
            })
            .child(text(shown).font(kit.ty.small).color(secondary)),
    )
}
