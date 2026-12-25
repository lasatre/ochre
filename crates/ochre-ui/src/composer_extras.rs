//! T3's composer extras: dropping or picking a folder (an `@folder` reference), the attach
//! menu's "Files…" and "Folder…", and the prompt length check before a send.

use std::path::{Path, PathBuf};

use crate::app::Incoming;
use ochre_i18n::{jsx, t};
use rune::{El, PopupItem, PopupMenu, Tx};
use rune_kit::Kit;

use crate::app::AppState;
use crate::composer::Pane;
use crate::icons;

/// T3's `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`.
pub(crate) const MAX_PROMPT_CHARS: usize = 120_000;

/// The folder as the composer's file link names it: workspace-relative inside the thread's
/// folder, else the absolute path (T3's `serializeComposerFileLink` of the path it was given).
fn folder_link(root: Option<&Path>, folder: &Path) -> String {
    if let Some(rel) = root.and_then(|root| folder.strip_prefix(root).ok()) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        if !rel.is_empty() {
            return crate::commands::file_link(&rel);
        }
    }
    let path = folder.to_string_lossy().replace('\\', "/");
    let link = crate::commands::file_link(&path);
    // An absolute path is not relative to the folder: drop file_link's "./".
    link.replacen("](./", "](", 1)
}

fn folder_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned())
}

/// How many characters over the limit the prompt is, as T3 counts (UTF-16 units of the
/// trimmed prompt, or of what the provider gets when quotes are expanded, whichever is more).
pub(crate) fn excess_characters(prompt: &str) -> usize {
    let prompt = prompt.trim();
    let own = prompt.encode_utf16().count();
    let expanded = crate::review::expand_citations(prompt)
        .encode_utf16()
        .count();
    own.max(expanded).saturating_sub(MAX_PROMPT_CHARS)
}

/// T3's message under the editor, with the numbers in the user's locale.
pub(crate) fn length_message(excess: usize) -> String {
    t!(
        "{count, plural, one {Prompt is {excess} character over the {limit}-character limit. Shorten or split it before sending.} other {Prompt is {excess} characters over the {limit}-character limit. Shorten or split it before sending.}}",
        count = excess,
        excess = group(excess),
        limit = group(MAX_PROMPT_CHARS)
    )
}

fn group(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl AppState {
    /// Dropped or picked folders become `@folder` references at the end of the draft.
    pub(crate) fn insert_folder_mentions(&mut self, folders: Vec<PathBuf>) {
        let root = self.workspace_root();
        for folder in folders {
            let link = folder_link(root.as_deref(), &folder);
            let name = folder_name(&folder);
            let edit = &mut self.cs_mut().edit;
            let end = edit.text.len();
            edit.set_caret(end);
            let before = edit.text.clone();
            if !before.is_empty() && !before.ends_with([' ', '\n']) {
                edit.insert(" ");
            }
            edit.insert_pill(link, &name);
            edit.insert(" ");
        }
        self.composer_changed();
    }

    /// T3's `:skill-name`: the host reads the skill's file and its instructions replace the word
    /// at `at` in the draft. A draft that changed meanwhile keeps its words and gets an error.
    pub(crate) fn insert_skill_text(&mut self, name: String, at: usize) {
        let Some(root) = self.workspace_root().map(|r| r.display().to_string()) else {
            return;
        };
        let (pane, before) = (self.subject_pane(), self.cs().edit.text.clone());
        self.cs_mut().reading_skill = true;
        self.ask_then(
            {
                let client = self.client.clone();
                async move {
                    client
                        .call::<ochre_wire::method::SkillTextMethod>(
                            ochre_wire::host_files::SkillTextParams {
                                project_root: Some(root),
                                name,
                            },
                        )
                        .await
                        .ok()
                        .and_then(|found| found.text)
                }
            },
            move |state, text| {
                state.as_pane(&pane, |state| {
                    state.cs_mut().reading_skill = false;
                    let untouched = state.cs().edit.text == before
                        && state.cs().edit.focus == at
                        && at <= before.len();
                    if !untouched {
                        return;
                    }
                    match text {
                        None => state.toast(
                            t!(
                                "Couldn't insert skill instructions. Choose a complete, readable local skill file."
                            ),
                            None,
                            true,
                            ochre_wire::source_control::Cta::None,
                        ),
                        Some(text) => {
                            if excess_characters(&format!("{}{text}\n{}", &before[..at], &before[at..])) > 0 {
                                state.toast(
                                    length_message(excess_characters(&format!("{text}\n{before}"))),
                                    None,
                                    true,
                                    ochre_wire::source_control::Cta::None,
                                );
                                return;
                            }
                            state.cs_mut().edit.insert(&format!("{text}\n"));
                            state.composer_changed();
                        }
                    }
                });
            },
        );
    }

    /// The composer's text is over the provider's limit: say so and keep it unsent.
    pub(crate) fn prompt_too_long(&mut self, prompt: &str) -> bool {
        let excess = excess_characters(prompt);
        if excess == 0 {
            return false;
        }
        self.cs_mut().length_error = Some(excess);
        true
    }
}

impl AppState {
    /// The pull requests of the open project's repository that the `#` query names: a number is
    /// looked up as the number, words search the titles (T3's `useComposerMenuItems`).
    pub(crate) fn search_pull_requests(&mut self, query: String) {
        if self
            .cs()
            .pr_search
            .as_ref()
            .is_some_and(|(q, _)| *q == query)
        {
            return;
        }
        let Some(project) = self
            .view()
            .map(|t| t.summary.thread.project_id.clone())
            .or_else(|| self.draft_project.clone())
        else {
            return;
        };
        self.cs_mut().pr_search = None;
        let pane = self.subject_pane();
        let api = self.pr_api();
        self.spawn_message(async move {
            let input = ochre_wire::pr_page_ops::PageListInput {
                state: ochre_wire::pr_page::ListState::All,
                project_id: Some(project.to_string()),
                text: query.clone(),
                limit: Some(20),
                ..Default::default()
            };
            let result = api.list(input).await.and_then(|list| {
                match (list.entries.is_empty(), list.errors.first()) {
                    (true, Some((_, error))) => Err(error.clone()),
                    _ => Ok(list.entries),
                }
            });
            Incoming::PullRequestsFound {
                pane,
                query,
                result,
            }
        });
    }

    /// The `#` menu's rows.
    pub(crate) fn pull_request_entries(&self, query: &str) -> Vec<crate::commands::Entry> {
        let Some((_, Ok(found))) = self.cs().pr_search.as_ref().filter(|(q, _)| q == query) else {
            return Vec::new();
        };
        let number = query.parse::<u64>().ok();
        found
            .iter()
            .filter(|e| number.is_none_or(|n| e.number == n))
            .map(|entry| crate::commands::Entry {
                name: format!("#{}", entry.number),
                description: format!("{} \u{b7} {}", entry.repository, entry.title),
                badge: None,
                pick: crate::commands::Pick::PullRequest(
                    format!("[#{} {}]({})", entry.number, entry.title, entry.url),
                    format!("#{}", entry.number),
                ),
                icon: Some(&icons::GIT_PR),
            })
            .collect()
    }

    /// What the `#` menu says when it has no rows.
    pub(crate) fn pull_request_empty(&self, query: &str) -> String {
        let project = self
            .view()
            .map(|t| t.summary.thread.project_id.clone())
            .or_else(|| self.draft_project.clone());
        let readable = project.is_some_and(|p| self.project_repository(&p).is_some());
        match self.cs().pr_search.as_ref().filter(|(q, _)| q == query) {
            _ if !readable => t!("Pull requests are not available for this project."),
            None => t!("Finding pull request..."),
            Some((_, Err(_))) => t!("Pull requests could not be read for this project."),
            Some(_) if query.is_empty() => t!("No pull requests found in this repository."),
            Some(_) => t!("No pull request matches {query}.", query = query),
        }
    }
}

/// T3's tooltip on a queued message's "Send now", by what it does: the first row names the
/// shortcut.
pub(crate) fn send_now_help(state: &AppState, position: usize, message: &str) -> String {
    let shortcut = (position == 0)
        .then(|| state.shortcut_label("thread.steerQueuedMessage"))
        .flatten();
    let running = state.is_running();
    let skips_compaction = running && state.compacts_first();
    let command = message.trim_start().starts_with('/')
        && !message
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("/goal");
    match (&shortcut, running, skips_compaction, command) {
        (Some(s), false, _, _) => t!(
            "Start a turn with this message ({shortcut})",
            shortcut = s.as_str()
        ),
        (Some(s), _, true, _) => t!(
            "Skip compaction and send this message ({shortcut})",
            shortcut = s.as_str()
        ),
        (Some(s), _, _, true) => t!(
            "Move this command to the front of the queue ({shortcut})",
            shortcut = s.as_str()
        ),
        (Some(s), ..) => t!(
            "Send into the current turn ({shortcut})",
            shortcut = s.as_str()
        ),
        (None, false, _, _) => t!("Start a turn with this message"),
        (None, _, true, _) => t!("Skip compaction and send this message"),
        (None, _, _, true) => t!("Move this command to the front of the queue"),
        (None, ..) => t!("Send into the current turn"),
    }
}

/// T3's attach button: "Files…", "Folder…" and "Secret…".
pub(crate) fn attach_button(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let label = t!("Attach");
    let anchor = state.ckey("attach-files");
    let menu_pane = pane.clone();
    // A page cannot name a folder of the host with a dialog.
    let folders = state.platform.capabilities().local_files;
    crate::view::icon_action_tx(&icons::PAPERCLIP, label, kit, {
        let anchor = anchor.clone();
        move |state, tx| {
            let mut menu = PopupMenu::new().item(PopupItem::new(
                "files",
                jsx!("Files…", context = "attach menu item, opens a file picker"),
            ));
            if folders {
                menu = menu.item(PopupItem::new(
                    "folder",
                    jsx!(
                        "Folder…",
                        context = "attach menu item, opens a folder picker"
                    ),
                ));
            }
            let menu = menu.item(PopupItem::new(
                "secret",
                jsx!(
                    "Secret…",
                    context = "attach menu item, opens a dialog to add an API key or password to the message"
                ),
            ));
            let pane = menu_pane.clone();
            let inner = pane.clone();
            state.show_menu(tx,
                menu,
                anchor.clone(),
                act_pick(&pane, move |state, picked, tx| match picked {
                    Some("files") => pick_files(&inner, tx),
                    Some("folder") => pick_folder(&inner, tx),
                    Some("secret") => state.open_add_secret(tx),
                    _ => {}
                }),
            );
        }
    })
    .key(anchor)
}

fn act_pick(
    pane: &Pane,
    f: impl FnOnce(&mut AppState, Option<&str>, &mut Tx) + 'static,
) -> impl FnOnce(&mut AppState, Option<&str>, &mut Tx) + 'static {
    let pane = pane.clone();
    move |state, picked, tx| state.as_pane(&pane, |state| f(state, picked, tx))
}

/// The picker behind "Attach files", for the composer and for a question's answer.
#[cfg(target_arch = "wasm32")]
pub(crate) fn pick_files(pane: &Pane, tx: &mut Tx) {
    let pane = pane.clone();
    tx.pick_files(
        rune::FileDialogOptions::default(),
        move |state: &mut AppState, picked, _| {
            if let Ok(Some(handles)) = picked {
                let files = handles.iter().filter_map(crate::page::PageFile::picked);
                let files = files.collect();
                state.as_pane(&pane, |state| state.attach_page_files(files));
            }
        },
    );
}

/// The picker behind "Attach files", for the composer and for a question's answer.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pick_files(pane: &Pane, tx: &mut Tx) {
    let pane = pane.clone();
    crate::dialogs::open_files(
        tx,
        rune::FileDialogOptions {
            title: t!("Attach files"),
            ..Default::default()
        },
        move |state, picked| {
            if let Some(paths) = crate::dialogs::told(state, picked) {
                state.as_pane(&pane, |state| state.attach_paths(paths));
            }
        },
    );
}

fn pick_folder(pane: &Pane, tx: &mut Tx) {
    let pane = pane.clone();
    crate::dialogs::open_folder(
        tx,
        rune::FileDialogOptions {
            title: t!("Attach a folder"),
            ..Default::default()
        },
        move |state, picked| {
            if let Some(path) = crate::dialogs::told(state, picked) {
                state.as_pane(&pane, |state| state.insert_folder_mentions(vec![path]));
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_link_relative_inside_the_workspace_and_absolute_outside() {
        let root = Path::new("C:/work/app");
        assert_eq!(
            folder_link(Some(root), Path::new("C:/work/app/src/ui")),
            "[ui](./src/ui)"
        );
        assert_eq!(
            folder_link(Some(root), Path::new("C:/other/docs")),
            "[docs](C:/other/docs)"
        );
    }

    #[test]
    fn the_length_check_counts_over_the_limit() {
        assert_eq!(excess_characters(&"a".repeat(MAX_PROMPT_CHARS)), 0);
        assert_eq!(
            excess_characters(&format!("  {} ", "a".repeat(MAX_PROMPT_CHARS + 5))),
            5
        );
        assert_eq!(group(120_000), "120,000");
    }
}
