//! The Files tree's right-click menu (T3's `FileBrowserPanel` context menu), the folder menus
//! behind the file breadcrumbs (`FileBreadcrumbs.tsx`), and "Collapse all folders".

use std::collections::BTreeMap;

use ochre_i18n::{jsx, t};
use rune::{PointerPress, PopupItem, PopupMenu, Tx};

use crate::app::AppState;

/// One entry of a folder as the breadcrumb menu lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderEntry {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) dir: bool,
}

/// The entries directly inside `folder` (`""` is the workspace root), folders first, from the
/// paths of every file in the tree.
pub(crate) fn folder_entries<'a>(
    paths: impl Iterator<Item = (&'a str, bool)>,
    folder: &str,
) -> Vec<FolderEntry> {
    let prefix = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    let mut found: BTreeMap<String, bool> = BTreeMap::new();
    for (path, folder_row) in paths {
        let Some(rest) = path.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() {
            continue;
        }
        match rest.split_once('/') {
            Some((name, _)) => {
                found.insert(name.to_owned(), true);
            }
            None => {
                found.entry(rest.to_owned()).or_insert(folder_row);
            }
        }
    }
    let mut entries: Vec<FolderEntry> = found
        .into_iter()
        .map(|(name, dir)| FolderEntry {
            path: format!("{prefix}{name}"),
            name,
            dir,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

fn parent_of(path: &str) -> Option<String> {
    path.rsplit_once('/').map(|(p, _)| p.to_owned())
}

fn could_not_save(path: &str, error: &dyn std::fmt::Display) -> String {
    t!(
        "Could not save {path}: {error}",
        path = path,
        error = error.to_string()
    )
}

/// Saves `text` where the person says; in a page, as a download.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_text(options: rune::FileDialogOptions, text: String, tx: &mut Tx) {
    crate::dialogs::save_file(tx, options, move |state, picked| {
        if let Some(path) = crate::dialogs::told(state, picked)
            && let Err(e) = state.platform.write(&path, text.as_bytes())
        {
            state.error = Some(could_not_save(&path.display().to_string(), &e));
        }
    });
}

/// Saves `text` where the person says; in a page, as a download.
#[cfg(target_arch = "wasm32")]
pub(crate) fn save_text(options: rune::FileDialogOptions, text: String, tx: &mut Tx) {
    save_in_page(options, tx, async move { Ok(text.into_bytes()) });
}

/// The browser asks where (or just downloads) while the click still counts; the bytes follow.
#[cfg(target_arch = "wasm32")]
pub(crate) fn save_in_page(
    options: rune::FileDialogOptions,
    tx: &mut Tx,
    bytes: impl std::future::Future<Output = Result<Vec<u8>, String>> + 'static,
) {
    tx.pick_save_file(options, move |state: &mut AppState, picked, _| {
        if let Ok(Some(handle)) = picked {
            state.spawn_page_save(handle, bytes);
        }
    });
}

#[cfg(target_arch = "wasm32")]
impl AppState {
    fn spawn_page_save(
        &self,
        handle: rune::FileHandle,
        bytes: impl std::future::Future<Output = Result<Vec<u8>, String>> + 'static,
    ) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let saved = match bytes.await {
                Ok(bytes) => handle.write(&bytes).await.map_err(|e| e.to_string()),
                Err(error) => Err(error),
            };
            if let Err(error) = saved {
                let error = could_not_save(handle.name(), &error);
                if sender.send(crate::app::Incoming::Failed(error)).is_ok() {
                    wake();
                }
            }
        });
    }
}

impl AppState {
    /// Every file (and ignored folder) of the loaded tree, by path.
    fn tree_paths(&self) -> Vec<(String, bool)> {
        let Some(tree) = &self.files.tree else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack: Vec<&str> = tree.children(None).collect();
        while let Some(id) = stack.pop() {
            stack.extend(tree.children(Some(id)));
            if let Some(node) = tree.get(id)
                && (!node.dir || node.data.is_some_and(|d| d.folder))
            {
                out.push((id.to_owned(), node.dir));
            }
        }
        out
    }

    fn tree_is_dir(&self, id: &str) -> bool {
        self.files
            .tree
            .as_ref()
            .and_then(|t| t.get(id))
            .is_some_and(|n| n.dir || n.data.is_some_and(|d| d.folder))
    }

    /// T3's tree row menu: Open preview, Download, Copy path, Copy mention, Add to chat.
    pub(crate) fn tree_menu(&mut self, id: &str, press: PointerPress, tx: &mut Tx) {
        let dir = self.tree_is_dir(id);
        let mut menu = PopupMenu::new();
        if !dir {
            menu = menu
                .item(PopupItem::new("open-preview", t!("Open preview")))
                .item(PopupItem::new(
                    "download",
                    t!("Download", context = "verb, saves a file"),
                ));
        }
        menu = menu
            .item(PopupItem::new("copy-path", t!("Copy path")))
            .item(PopupItem::new("copy-mention", t!("Copy mention")))
            .item(PopupItem::new("add-to-chat", t!("Add to chat")));
        let path = id.to_owned();
        self.show_menu(
            tx,
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("open-preview") => state.open_file(&path, None),
                Some("download") => state.download_file(&path, tx),
                Some("copy-path") => {
                    let full = state.workspace_root().map_or_else(
                        || path.clone(),
                        |root| root.join(&path).display().to_string(),
                    );
                    tx.copy(full);
                }
                Some("copy-mention") => tx.copy(crate::commands::file_link(&path)),
                Some("add-to-chat") => {
                    let name = path
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(&path);
                    state.add_chip(crate::commands::file_link(&path), name, false, tx);
                }
                _ => {}
            },
        );
    }

    /// Saves a file of a host elsewhere where the person says.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn save_from_host(
        &mut self,
        asset: ochre_wire::workspace::AssetRef,
        path: &str,
        tx: &mut Tx,
    ) {
        let options = rune::FileDialogOptions {
            title: t!("Save file"),
            file_name: Some(crate::dialogs::plain_name(path)),
            ..Default::default()
        };
        let client = self.client.clone();
        crate::dialogs::save_file(tx, options, move |state, picked| {
            let Some(target) = crate::dialogs::told(state, picked) else {
                return;
            };
            let platform = state.platform.clone();
            state.ask_then(
                async move {
                    use base64::Engine as _;
                    let shown = target.display().to_string();
                    let failed = |e: &dyn std::fmt::Display| could_not_save(&shown, e);
                    let got = client
                        .call::<ochre_wire::method::AssetGet>(asset)
                        .await
                        .map_err(|e| failed(&e.message()))?;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(got.data)
                        .map_err(|e| failed(&e))?;
                    platform.write(&target, &bytes).map_err(|e| failed(&e))
                },
                |state, saved: Result<(), String>| {
                    if let Err(error) = saved {
                        state.error = Some(error);
                    }
                },
            );
        });
    }

    /// T3's "Save file": a copy of the file wherever the person says.
    pub(crate) fn download_file(&mut self, path: &str, tx: &mut Tx) {
        let Some(root) = self.workspace_root() else {
            return;
        };
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        let options = rune::FileDialogOptions {
            title: t!("Save file"),
            file_name: Some(name),
            ..Default::default()
        };
        #[cfg(target_arch = "wasm32")]
        {
            let _ = root;
            let asset = self.file_asset(path);
            let client = self.client.clone();
            save_in_page(options, tx, async move {
                use base64::Engine as _;
                let got = client
                    .call::<ochre_wire::method::AssetGet>(asset)
                    .await
                    .map_err(|e| e.message())?;
                base64::engine::general_purpose::STANDARD
                    .decode(got.data)
                    .map_err(|e| e.to_string())
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.host_fs.is_local() {
                self.save_from_host(self.file_asset(path), path, tx);
                return;
            }
            let source = root.join(path);
            crate::dialogs::save_file(tx, options, move |state, picked| {
                if let Some(target) = crate::dialogs::told(state, picked)
                    && let Err(e) = state.platform.copy(&source, &target)
                {
                    state.error = Some(could_not_save(&target.display().to_string(), &e));
                }
            });
        }
    }

    /// The folder menu behind a breadcrumb's chevron; picking a folder lists it in turn.
    pub(crate) fn folder_menu(
        &mut self,
        root: String,
        folder: String,
        project: String,
        anchor: String,
        tx: &mut Tx,
    ) {
        if self.files.tree.is_none() {
            self.load_tree();
            self.show_menu(
                tx,
                PopupMenu::new()
                    .item(PopupItem::new("none", jsx!("Loading folder…")).enabled(false)),
                anchor.as_str(),
                |_: &mut AppState, _, _| {},
            );
            return;
        }
        let paths = self.tree_paths();
        let entries = folder_entries(paths.iter().map(|(p, d)| (p.as_str(), *d)), &folder);
        let parent = (!folder.is_empty())
            .then(|| parent_of(&folder).unwrap_or_default())
            .filter(|p| {
                folder != root
                    && (root.is_empty() || *p == root || p.starts_with(&format!("{root}/")))
            });
        let label_of = |path: &str| {
            if path.is_empty() {
                project.clone()
            } else {
                path.rsplit('/').next().unwrap_or(path).to_owned()
            }
        };
        let current = match self.active_tab() {
            Some(crate::files::Tab::File(p)) => Some(p.clone()),
            _ => None,
        };
        let mut menu = PopupMenu::new();
        if let Some(parent) = &parent {
            menu = menu
                .item(PopupItem::new(
                    "back",
                    t!("Back to {parent}", parent = label_of(parent)),
                ))
                .separator();
        }
        if entries.is_empty() {
            menu = menu.item(PopupItem::new("none", t!("This folder is empty.")).enabled(false));
        }
        for (i, entry) in entries.iter().enumerate() {
            let title = if entry.dir {
                format!("{}  \u{203a}", entry.name)
            } else {
                entry.name.clone()
            };
            menu = menu.item(
                PopupItem::new(format!("e{i}"), title)
                    .checked(current.as_deref() == Some(entry.path.as_str())),
            );
        }
        self.show_menu(
            tx,
            menu,
            anchor.clone(),
            move |state: &mut AppState, picked, tx: &mut Tx| {
                let Some(picked) = picked else {
                    return;
                };
                if picked == "back" {
                    if let Some(parent) = parent {
                        state.folder_menu(root, parent, project, anchor, tx);
                    }
                    return;
                }
                let Some(entry) = picked
                    .strip_prefix('e')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| entries.get(i))
                else {
                    return;
                };
                if entry.dir {
                    state.folder_menu(root, entry.path.clone(), project, anchor, tx);
                } else {
                    state.open_file(&entry.path, None);
                }
            },
        );
    }

    /// T3's "Collapse all folders" / "Expand all folders" in the Files header.
    pub(crate) fn toggle_all_folders(&mut self) {
        let open = self.all_folders_open();
        if let Some(tree) = &mut self.files.tree {
            if open {
                tree.collapse_all();
            } else {
                tree.expand_all();
            }
        }
    }

    /// Whether the tree has folders and each of them is open.
    pub(crate) fn all_folders_open(&self) -> bool {
        let Some(tree) = &self.files.tree else {
            return false;
        };
        let mut any = false;
        let mut stack: Vec<&str> = tree.children(None).collect();
        while let Some(id) = stack.pop() {
            stack.extend(tree.children(Some(id)));
            if tree.is_branch(id) {
                any = true;
                if !tree.is_expanded(id) {
                    return false;
                }
            }
        }
        any
    }

    pub(crate) fn tree_has_folders(&self) -> bool {
        let Some(tree) = &self.files.tree else {
            return false;
        };
        let mut stack: Vec<&str> = tree.children(None).collect();
        while let Some(id) = stack.pop() {
            if tree.is_branch(id) {
                return true;
            }
            stack.extend(tree.children(Some(id)));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_lists_its_direct_entries_folders_first() {
        let paths = [
            ("src/main.rs", false),
            ("src/ui/mod.rs", false),
            ("src/ui/new.rs", false),
            ("README.md", false),
            ("target", true),
        ];
        let at = |f: &str| folder_entries(paths.iter().copied(), f);
        let root: Vec<_> = at("").into_iter().map(|e| (e.name, e.dir)).collect();
        assert_eq!(
            root,
            vec![
                ("src".to_owned(), true),
                ("target".to_owned(), true),
                ("README.md".to_owned(), false)
            ]
        );
        let src: Vec<_> = at("src").into_iter().map(|e| e.path).collect();
        assert_eq!(src, vec!["src/ui", "src/main.rs"]);
        assert!(at("docs").is_empty());
    }
}
