//! T3's issue tracker settings (`components/settings/IssueTrackerSettings.tsx`): Linear and Jira
//! accounts, each with the credential kept in the secret store and the per-project bindings of
//! the tracker's teams or projects that put its issues beside the git host's. Shown under
//! Settings > Source control.

use std::collections::{BTreeMap, BTreeSet};

use ochre_engine::issues::connections::{ConnectInput, Connection, ConnectionList};
use ochre_engine::issues::store::Binding;
use ochre_i18n::{jsx, t};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, TextInput};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::issue_page::Reply;
use crate::settings_view::{plain_row, section};
use crate::view::glyph;

/// What the credential forms hold, by row.
#[derive(Default)]
pub(crate) struct TrackerUi {
    pub(crate) expanded: BTreeSet<String>,
    pub(crate) adding: BTreeSet<String>,
    pub(crate) token: BTreeMap<String, TextEdit>,
    pub(crate) fields: BTreeMap<(String, String), TextEdit>,
    pub(crate) reveal: BTreeSet<String>,
    /// The row a request is for, and the failure it ended with.
    pub(crate) busy: Option<String>,
    pub(crate) failure: Option<(String, String)>,
    /// The project binding menu that is open: `row key|project id`.
    pub(crate) picker: Option<String>,
    pub(crate) loading: bool,
}

fn row_key(tracker: &str, account: Option<&str>) -> String {
    format!("{tracker}:{}", account.unwrap_or(""))
}

impl AppState {
    pub(crate) fn load_issue_trackers(&mut self) {
        if self.issues.tracker_ui.loading {
            return;
        }
        self.issues.tracker_ui.loading = true;
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            Incoming::Issue(Box::new(Reply::Trackers(Box::new(
                ochre.issue_trackers().await,
            ))))
        });
    }

    /// Settings > Source control is open and has not read the trackers yet.
    pub(crate) fn issue_settings_tick(&mut self) {
        if self.settings_open
            && self.on_source_control_page()
            && self.issues.trackers.is_none()
            && !self.issues.tracker_ui.loading
        {
            self.load_issue_trackers();
        }
    }

    pub(crate) fn issue_connected(&mut self, result: Result<Box<Connection>, String>) {
        let ui = &mut self.issues.tracker_ui;
        let row = ui.busy.take();
        match result {
            Ok(c) => {
                let key = row_key(c.descriptor.tracker, c.account_id.as_deref());
                ui.failure = None;
                // The draft is spent; an added account's form closes.
                if let Some(row) = &row {
                    ui.token.remove(row);
                    ui.adding.remove(row);
                    ui.fields.retain(|(r, _), _| r != row);
                }
                ui.token.remove(&key);
            }
            Err(e) => ui.failure = row.map(|r| (r, e)),
        }
        ui.loading = false;
        self.load_issue_trackers();
        self.load_issue_list(false);
    }

    pub(crate) fn issue_bound(&mut self, result: Result<(), String>) {
        self.issues.tracker_ui.busy = None;
        if let Err(e) = result {
            self.toast(
                t!("The request failed."),
                Some(e),
                true,
                ochre_engine::source_control::Cta::None,
            );
        }
        self.issues.tracker_ui.loading = false;
        self.load_issue_trackers();
        self.load_issue_list(false);
    }

    /// Saves the draft credential of a row (a new account when `add`).
    fn issue_connect(&mut self, c: &Connection, add: bool) {
        let tracker = c.descriptor.tracker;
        let key = if add {
            format!("{tracker}:new")
        } else {
            row_key(tracker, c.account_id.as_deref())
        };
        let ui = &mut self.issues.tracker_ui;
        let token = ui.token.get(&key).map(|e| e.text.trim().to_owned());
        let Some(token) = token.filter(|t| !t.is_empty()) else {
            return;
        };
        let mut fields = BTreeMap::new();
        for f in &c.descriptor.fields {
            let value = ui
                .fields
                .get(&(key.clone(), f.key.to_owned()))
                .map(|e| e.text.trim().to_owned())
                .or_else(|| (!add).then(|| c.fields.get(f.key).cloned()).flatten())
                .unwrap_or_default();
            if value.is_empty() {
                ui.failure = Some((
                    key.clone(),
                    t!("Enter the {field} first.", field = f.label.to_lowercase()),
                ));
                return;
            }
            fields.insert(f.key.to_owned(), value);
        }
        ui.busy = Some(key.clone());
        ui.failure = None;
        let input = ConnectInput {
            tracker: tracker.to_owned(),
            account_id: if add { None } else { c.account_id.clone() },
            add_account: add,
            token: Some(token),
            fields,
        };
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = ochre
                .issue_tracker_connect(input)
                .await
                .map(Box::new)
                .map_err(|e| e.to_string());
            Incoming::Issue(Box::new(Reply::Connected(result)))
        });
    }

    fn issue_disconnect(&mut self, c: &Connection) {
        let key = row_key(c.descriptor.tracker, c.account_id.as_deref());
        self.issues.tracker_ui.busy = Some(key);
        let input = ConnectInput {
            tracker: c.descriptor.tracker.to_owned(),
            account_id: c.account_id.clone(),
            add_account: false,
            token: None,
            fields: BTreeMap::new(),
        };
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = ochre
                .issue_tracker_connect(input)
                .await
                .map(Box::new)
                .map_err(|e| e.to_string());
            Incoming::Issue(Box::new(Reply::Connected(result)))
        });
    }

    /// Binds a project to the scopes picked, or unbinds it with none.
    fn issue_bind(&mut self, project: &str, c: &Connection, scopes: Vec<String>) {
        self.issues.tracker_ui.busy = Some(row_key(c.descriptor.tracker, c.account_id.as_deref()));
        let binding = scopes.split_first().map(|(first, rest)| Binding {
            tracker: c.descriptor.tracker.to_owned(),
            account_id: c.account_id.clone(),
            scope: first.clone(),
            additional_scopes: rest.to_vec(),
        });
        let (project, account) = (ochre_core::ProjectId::from(project), c.account_id.clone());
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = ochre
                .issue_tracker_bind(project, binding, account)
                .await
                .map_err(|e| e.to_string());
            Incoming::Issue(Box::new(Reply::Bound(result)))
        });
    }
}

/// The line under a tracker's name (T3's `issueTrackerSummary`).
fn summary(c: &Connection, bindings: &BTreeMap<String, Binding>) -> String {
    if !c.connected {
        // Mid-sentence case, keeping an acronym: "personal API key", "API token".
        let credential: Vec<String> = c
            .descriptor
            .credential_label
            .split(' ')
            .map(|w| {
                if w == w.to_uppercase() {
                    w.to_owned()
                } else {
                    w.to_lowercase()
                }
            })
            .collect();
        return match credential.join(" ").as_str() {
            "personal API key" => {
                t!("Not connected. Add your personal API key to list its issues.")
            }
            "API token" => t!("Not connected. Add your API token to list its issues."),
            other => format!("Not connected. Add your {other} to list its issues."),
        };
    }
    let Some(account) = &c.account else {
        return c
            .detail
            .clone()
            .unwrap_or_else(|| t!("The saved credential was rejected."));
    };
    let linked = bindings
        .values()
        .filter(|b| b.tracker == c.descriptor.tracker && b.account_id == c.account_id)
        .count();
    if linked == 0 {
        return match c.descriptor.tracker {
            "linear" => t!(
                "Connected as {account} · no projects linked yet. Link one to a Linear team to list its issues.",
                account = account.as_str()
            ),
            "jira" => t!(
                "Connected as {account} · no projects linked yet. Link one to a Jira project to list its issues.",
                account = account.as_str()
            ),
            _ => format!("Connected as {account}"),
        };
    }
    t!(
        "{count, plural, one {Connected as {account} · {count} project linked} other {Connected as {account} · {count} projects linked}}",
        account = account.as_str(),
        count = linked
    )
}

/// The Issue trackers section, or nothing while the list is unread.
pub(crate) fn issue_trackers_section(
    state: &AppState,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Option<El> {
    let title = t!("Issue trackers");
    let Some(list) = state.issues.trackers.as_deref() else {
        return Some(section(
            kit,
            &title,
            "",
            vec![plain_row(kit, &t!("Loading…"), None, el().size(1.0, 1.0))],
        ));
    };
    let mut rows = vec![];
    let mut bindings: BTreeMap<String, Binding> = list.bindings.clone();
    bindings.extend(list.account_bindings.clone());
    for tracker in &list.trackers {
        let added: Vec<&Connection> = list
            .accounts
            .iter()
            .filter(|a| a.descriptor.tracker == tracker.descriptor.tracker)
            .collect();
        // Another account is added from the first one's row, which stays while any is connected.
        let can_add = tracker.connected || !added.is_empty();
        for account in std::iter::once(tracker).chain(added) {
            rows.push(tracker_row(
                state,
                account,
                &bindings,
                can_add && account.account_id.is_none(),
                list,
                kit,
                overlays,
            ));
        }
    }
    Some(section(kit, &title, "", rows))
}

fn tracker_row(
    state: &AppState,
    c: &Connection,
    bindings: &BTreeMap<String, Binding>,
    can_add: bool,
    list: &ConnectionList,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let ui = &state.issues.tracker_ui;
    let key = row_key(c.descriptor.tracker, c.account_id.as_deref());
    let expanded = ui.expanded.contains(&key);
    let usable = c.connected && c.account.is_some();
    let mut name = row()
        .gap(8.0)
        .center_y()
        .wrap()
        .child(row().size(16.0, 16.0).center().child(glyph(
            &icons::TICKET,
            14.0,
            if usable {
                kit.c.success.fg
            } else {
                kit.c.icon_faint
            },
        )));
    name = name.child(
        text(c.descriptor.display_name)
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base),
    );
    if let Some(w) = &c.workspace {
        name = name.child(text(w.clone()).font(kit.ty.small).color(kit.c.text_muted));
    }
    if c.connected && c.account.is_none() {
        name = name.child(
            text(jsx!("Credential rejected"))
                .font(kit.ty.small)
                .color(kit.c.danger.fg),
        );
    }
    let toggle_key = key.clone();
    let head = row()
        .key(format!("issue-tracker-{key}"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(name)
                .child(
                    text(summary(c, bindings))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            el().key(format!("issue-tracker-toggle-{key}"))
                .role("button")
                .label(t!(
                    "Toggle {tracker} details",
                    tracker = c.descriptor.display_name
                ))
                .focusable(true)
                .size(28.0, 28.0)
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    let ui = &mut state.issues.tracker_ui;
                    if !ui.expanded.remove(&toggle_key) {
                        ui.expanded.insert(toggle_key.clone());
                    }
                })
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_UP
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    13.0,
                    kit.c.icon_muted,
                )),
        );
    let mut out = col().w_full().child(head);
    if !expanded {
        return out;
    }
    let mut body = col().w_full().pb(8.0);
    for f in &c.descriptor.fields {
        body = body.child(field_row(
            state,
            c,
            &key,
            f.key,
            f.label,
            f.placeholder,
            kit,
        ));
    }
    body = body.child(credential_row(state, c, &key, kit));
    if usable {
        body = body.child(bindings_rows(state, c, bindings, list, kit, overlays));
    }
    if can_add {
        body = body.child(add_account_row(state, c, kit));
    }
    out = out.child(body);
    out
}

fn input_width() -> f32 {
    224.0
}

fn field_row(
    state: &AppState,
    c: &Connection,
    key: &str,
    field: &'static str,
    label: &'static str,
    placeholder: Option<&'static str>,
    kit: &Kit,
) -> El {
    let slot = (key.to_owned(), field.to_owned());
    let saved = c.fields.get(field).cloned().unwrap_or_default();
    let draft = state.issues.tracker_ui.fields.get(&slot);
    let empty = TextEdit::default();
    // A saved value shows until the person types over it.
    let shown = match draft {
        Some(d) => d,
        None => &empty,
    };
    let mut input = TextInput::new(shown)
        .label(label.to_owned())
        .placeholder(if saved.is_empty() {
            placeholder.unwrap_or_default().to_owned()
        } else {
            saved
        })
        .width(Some(input_width()));
    let slot2 = slot.clone();
    input = input.on_edit(move |state: &mut AppState| {
        state
            .issues
            .tracker_ui
            .fields
            .entry(slot2.clone())
            .or_default()
    });
    plain_row(
        kit,
        label,
        None,
        input.build(kit).key(format!("issue-field-{key}-{field}")),
    )
}

fn credential_row(state: &AppState, c: &Connection, key: &str, kit: &Kit) -> El {
    let ui = &state.issues.tracker_ui;
    let empty = TextEdit::default();
    let edit = ui.token.get(key).unwrap_or(&empty);
    let revealed = ui.reveal.contains(key);
    let (k_edit, k_reveal, k_save) = (key.to_owned(), key.to_owned(), key.to_owned());
    let (c_save, c_off) = (c.clone(), c.clone());
    let mut description = col().gap(2.0).child(
        text(t!("Stored on this computer."))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
    );
    if let Some(url) = c.descriptor.help_url {
        description = description.child(
            row()
                .key(format!("issue-help-{key}"))
                .role("link")
                .label(t!("Create one"))
                .focusable(true)
                .gap(4.0)
                .center_y()
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    let _ = tx.open_url(url);
                })
                .child(
                    text(t!("Create one"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(glyph(&icons::EXTERNAL_LINK, 11.0, kit.c.icon_muted)),
        );
    }
    if let Some((row_key, error)) = &ui.failure
        && row_key == key
    {
        description = description.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let busy = ui.busy.as_deref() == Some(key);
    let control = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(edit)
                .label(c.descriptor.credential_label.to_owned())
                .placeholder(if c.connected {
                    "••••••••".to_owned()
                } else {
                    String::new()
                })
                .width(Some(input_width() - 56.0))
                .secure()
                .revealed(revealed)
                .on_edit(move |state: &mut AppState| {
                    state
                        .issues
                        .tracker_ui
                        .token
                        .entry(k_edit.clone())
                        .or_default()
                })
                .on_submit({
                    let c = c_save.clone();
                    move |state: &mut AppState, _| state.issue_connect(&c, false)
                })
                .build(kit)
                .key(format!("issue-token-{key}")),
        )
        .child(crate::pr_page::icon_button(
            "issue-token-reveal",
            if revealed {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            &t!("Reveal"),
            kit,
            move |state| {
                let ui = &mut state.issues.tracker_ui;
                if !ui.reveal.remove(&k_reveal) {
                    ui.reveal.insert(k_reveal.clone());
                }
            },
        ))
        .child(
            Button::new(if busy { t!("Saving…") } else { jsx!("Save") })
                .control_size(ControlSize::Small)
                .disabled(busy || edit.text.trim().is_empty())
                .on_press(move |state: &mut AppState| {
                    let _ = &k_save;
                    state.issue_connect(&c_save, false)
                })
                .build(kit)
                .key(format!("issue-token-save-{key}")),
        )
        .children(c.connected.then(|| {
            crate::pr_page::icon_button(
                "issue-token-disconnect",
                &icons::CLOSE,
                &t!("Disconnect {tracker}", tracker = c.descriptor.display_name),
                kit,
                move |state| state.issue_disconnect(&c_off),
            )
        }));
    row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(24.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(c.descriptor.credential_label)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(description),
        )
        .child(control)
}

/// One picker per project: which of the tracker's scopes it reads, if any.
fn bindings_rows(
    state: &AppState,
    c: &Connection,
    bindings: &BTreeMap<String, Binding>,
    _list: &ConnectionList,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let projects = &state.projects;
    let mut out = col().w_full();
    if projects.is_empty() || c.scopes.is_empty() {
        return out;
    }
    out = out.child(plain_row(
        kit,
        &t!("Projects"),
        Some(&t!(
            "Pick one or more {tracker} {scope}s for each project. Their issues list beside the repository's own, and agents file new issues in the first one unless asked for another.",
            tracker = c.descriptor.display_name,
            scope = c.descriptor.scope_noun
        )),
        el().size(1.0, 1.0),
    ));
    let key = row_key(c.descriptor.tracker, c.account_id.as_deref());
    for project in projects {
        if project.archived_at.is_some() {
            continue;
        }
        // A project bound to another tracker or account keeps that binding; here it shows unbound.
        let bound: Vec<String> = bindings
            .get(project.id.as_str())
            .filter(|b| b.tracker == c.descriptor.tracker && b.account_id == c.account_id)
            .map(Binding::scopes)
            .unwrap_or_default();
        let label = if bound.is_empty() {
            t!("Not bound")
        } else {
            bound
                .iter()
                .map(|k| {
                    c.scopes
                        .iter()
                        .find(|s| &s.key == k)
                        .map_or_else(|| k.clone(), |s| s.name.clone())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let pick_key = format!("{key}|{}", project.id);
        let trigger = row()
            .key(format!("issue-bind-{pick_key}"))
            .role("button")
            .label(t!(
                "{tracker} {scope} for {project}",
                tracker = c.descriptor.display_name,
                scope = c.descriptor.scope_noun,
                project = project.name.as_str()
            ))
            .focusable(true)
            .w(input_width())
            .h(28.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(kit.radius.md)
            .fill(kit.c.layer_01)
            .border(1.0, kit.c.border_strong)
            .hover(kit.c.hover)
            .child(
                text(label)
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint))
            .on_press({
                let pk = pick_key.clone();
                move |state: &mut AppState| {
                    let ui = &mut state.issues.tracker_ui;
                    ui.picker = if ui.picker.as_deref() == Some(pk.as_str()) {
                        None
                    } else {
                        Some(pk.clone())
                    };
                }
            });
        let mut menu = Menu::new(format!("issue-bind-menu-{pick_key}"))
            .label(project.name.clone())
            .trigger(trigger)
            .open(state.issues.tracker_ui.picker.as_deref() == Some(pick_key.as_str()))
            .on_close(|state: &mut AppState| state.issues.tracker_ui.picker = None)
            .min_width(input_width());
        for (i, scope) in c.scopes.iter().enumerate() {
            let on = bound.contains(&scope.key);
            let (conn, pid, current, skey) = (
                c.clone(),
                project.id.to_string(),
                bound.clone(),
                scope.key.clone(),
            );
            menu = menu.item(
                MenuItem::new(format!("{} ({})", scope.name, scope.key))
                    .key(format!("issue-bind-scope-{pick_key}-{i}"))
                    .checked(on)
                    .on_select(move |state: &mut AppState| {
                        // The picks stay in the order they were made, the first being where
                        // agents file new issues.
                        let mut next = current.clone();
                        if on {
                            next.retain(|k| *k != skey);
                        } else {
                            next.push(skey.clone());
                        }
                        state.issues.tracker_ui.picker = None;
                        state.issue_bind(&pid, &conn, next);
                    }),
            );
        }
        out = out.child(plain_row(
            kit,
            &project.name,
            None,
            menu.build(kit, overlays),
        ));
    }
    out
}

fn add_account_row(state: &AppState, c: &Connection, kit: &Kit) -> El {
    let key = format!("{}:new", c.descriptor.tracker);
    let adding = state.issues.tracker_ui.adding.contains(&key);
    if !adding {
        let k = key.clone();
        return plain_row(
            kit,
            &t!("Another account"),
            Some(&t!(
                "Connect a second {tracker} workspace or user.",
                tracker = c.descriptor.display_name
            )),
            Button::new(t!("Add account"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| {
                    state.issues.tracker_ui.adding.insert(k.clone());
                })
                .build(kit)
                .key(format!("issue-add-account-{}", c.descriptor.tracker)),
        );
    }
    let mut out = col().w_full();
    for f in &c.descriptor.fields {
        let slot = (key.clone(), f.key.to_owned());
        let empty = TextEdit::default();
        let edit = state.issues.tracker_ui.fields.get(&slot).unwrap_or(&empty);
        let s2 = slot.clone();
        out = out.child(plain_row(
            kit,
            f.label,
            None,
            TextInput::new(edit)
                .label(f.label.to_owned())
                .placeholder(f.placeholder.unwrap_or_default().to_owned())
                .width(Some(input_width()))
                .on_edit(move |state: &mut AppState| {
                    state
                        .issues
                        .tracker_ui
                        .fields
                        .entry(s2.clone())
                        .or_default()
                })
                .build(kit)
                .key(format!(
                    "issue-new-field-{}-{}",
                    c.descriptor.tracker, f.key
                )),
        ));
    }
    let empty = TextEdit::default();
    let edit = state.issues.tracker_ui.token.get(&key).unwrap_or(&empty);
    let (k_edit, conn) = (key.clone(), c.clone());
    let busy = state.issues.tracker_ui.busy.as_deref() == Some(key.as_str());
    let mut description = col().gap(2.0).child(
        text(t!(
            "For the new {tracker} account.",
            tracker = c.descriptor.display_name
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted),
    );
    if let Some((row_key, error)) = &state.issues.tracker_ui.failure
        && *row_key == key
    {
        description = description.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    out.child(
        row()
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(24.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(c.descriptor.credential_label)
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(description),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(edit)
                            .label(c.descriptor.credential_label.to_owned())
                            .width(Some(input_width() - 56.0))
                            .secure()
                            .on_edit(move |state: &mut AppState| {
                                state
                                    .issues
                                    .tracker_ui
                                    .token
                                    .entry(k_edit.clone())
                                    .or_default()
                            })
                            .build(kit)
                            .key(format!("issue-new-token-{}", c.descriptor.tracker)),
                    )
                    .child(
                        Button::new(jsx!("Save"))
                            .control_size(ControlSize::Small)
                            .disabled(busy || edit.text.trim().is_empty())
                            .on_press(move |state: &mut AppState| state.issue_connect(&conn, true))
                            .build(kit)
                            .key(format!("issue-new-save-{}", c.descriptor.tracker)),
                    ),
            ),
    )
}
