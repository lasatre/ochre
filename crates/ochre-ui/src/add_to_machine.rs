//! T3's "Add to another machine" (`AddProjectToMachineDialog`): the other machine clones the
//! draft's repository, and the draft goes on there. That machine fetches it with its own login;
//! nothing of this one's is sent.

use ochre_core::ProjectId;
use ochre_i18n::t;
use ochre_wire::method::ProjectClone;
use ochre_wire::projects::CloneParams;
use ochre_wire::repository_identity::{
    CloneProtocol, RepositoryIdentity, clone_protocol, clone_url_for,
};
use ochre_wire::source_control::Cta;
use rune::{El, TextEdit, Tx, col, text};
use rune_kit::{Button, Dialog, Kit, SegmentedControl};

use crate::app::AppState;
use crate::broadcast::TextInput;
use crate::machines::Place;
use crate::machines_ui::{field, footer};

pub(crate) struct Adding {
    id: u64,
    /// The draft that goes there once the project does.
    key: String,
    repository: RepositoryIdentity,
    url: String,
    name: String,
    to: Place,
    folder: TextEdit,
    busy: bool,
    problem: Option<String>,
}

#[cfg(test)]
impl Adding {
    pub(crate) fn type_folder(&mut self, folder: &str) {
        self.folder.replace_text(folder);
    }

    pub(crate) fn failed(&self) -> bool {
        !self.busy && self.problem.is_some()
    }
}

const PROTOCOLS: [CloneProtocol; 2] = [CloneProtocol::Ssh, CloneProtocol::Https];

impl AppState {
    /// The machines that can clone the draft's project and do not have it.
    pub(crate) fn add_targets(&self) -> Vec<Place> {
        let project = self.draft_project.as_ref();
        let repository = project.and_then(|id| self.repository_of(id));
        if repository.is_none_or(|r| r.url.is_none()) {
            return Vec::new();
        }
        let mut places = self.places();
        places.retain(|place| {
            *place != self.place
                && self
                    .at(place)
                    .is_some_and(|there| there.answers() && !self.has_project_on(there))
        });
        places
    }

    pub(crate) fn open_add_to_machine(&mut self) {
        let Some(to) = self.add_targets().into_iter().next() else {
            return;
        };
        let (Some(key), Some(project)) = (self.draft_key(), self.draft_project.clone()) else {
            return;
        };
        let Some(repository) = self.repository_of(&project) else {
            return;
        };
        let Some(url) = repository.url.clone() else {
            return;
        };
        let name = self.projects.iter().find(|p| p.id == project);
        let name = name.map(|p| p.name.clone()).unwrap_or_default();
        self.machines_ui.moves += 1;
        self.machines_ui.adding = Some(Box::new(Adding {
            id: self.machines_ui.moves,
            key,
            name: repository.name.clone().unwrap_or(name),
            repository,
            url,
            to: to.clone(),
            folder: TextEdit::default(),
            busy: false,
            problem: None,
        }));
        self.add_to(to);
    }

    fn add_to(&mut self, to: Place) {
        let Some(there) = self.at(&to) else { return };
        let start = crate::folders::initial_query(&there.settings.add_project_base_directory);
        // Its answer names that machine's home folder, which `~` is there.
        if let Some(path) = crate::folders::expand(&there.host_fs, &start) {
            there.host_fs.folders(&path);
        }
        if let Some(adding) = &mut self.machines_ui.adding {
            adding.folder.replace_text(&start);
            adding.to = to;
            adding.problem = None;
        }
    }

    fn add_now(&mut self) {
        let Some(adding) = self.machines_ui.adding.as_deref().filter(|a| !a.busy) else {
            return;
        };
        let there = self.at(&adding.to).filter(|there| there.answers());
        let folder =
            there.and_then(|there| crate::folders::target(&there.host_fs, &adding.folder.text));
        let problem = match (there, &folder) {
            (None, _) => Some(t!("{name} is offline", name = self.name_of(&adding.to))),
            (_, None) => Some(t!("Choose a folder on the other machine.")),
            _ => None,
        };
        let (id, to, key) = (adding.id, adding.to.clone(), adding.key.clone());
        if let (Some(there), Some(folder), None) = (there, folder, &problem) {
            let client = there.client.clone();
            let path = &adding.repository.path;
            let params = CloneParams {
                url: adding.url.clone(),
                parent: folder.to_string_lossy().into_owned(),
                subdirectory: (!path.is_empty()).then(|| path.clone()),
            };
            // The answer is for the window, which may show another machine by then.
            self.off_thread(
                move || {
                    let (sender, answer) = std::sync::mpsc::channel();
                    let asking = client.clone();
                    client.spawn(async move {
                        let _ = sender.send(asking.call::<ProjectClone>(params).await);
                    });
                    match answer.recv() {
                        Ok(Ok(made)) => Ok(made.project_id),
                        Ok(Err(e)) => Err(crate::client_calls::engine_text(&e)),
                        Err(_) => Err(String::new()),
                    }
                },
                move |state, made, tx| state.added(id, &to, &key, made, tx),
            );
        }
        if let Some(adding) = &mut self.machines_ui.adding {
            adding.busy = problem.is_none();
            adding.problem = problem;
        }
    }

    fn added(
        &mut self,
        id: u64,
        to: &Place,
        key: &str,
        made: Result<ProjectId, String>,
        tx: &mut Tx,
    ) {
        let open = self.machines_ui.adding.as_mut().filter(|a| a.id == id);
        match (open, made) {
            (Some(adding), Err(why)) => {
                adding.busy = false;
                adding.problem = Some(why);
            }
            (None, Err(why)) => {
                self.toast(t!("Could not start the clone."), Some(why), true, Cta::None);
            }
            (Some(_), Ok(project)) => {
                self.machines_ui.adding = None;
                if self.draft_key().as_deref() == Some(key) {
                    self.move_draft_on(to, project, tx);
                }
            }
            // The dialog was closed: the project is there, and the draft stays.
            (None, Ok(_)) => {}
        }
    }
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(adding) = state.machines_ui.adding.as_deref() else {
        return;
    };
    let close = |state: &mut AppState| state.machines_ui.adding = None;
    let small = |words: String, color| text(words).font(kit.ty.small).color(color).wrap();
    let machine = state.name_of(&adding.to);
    let mut body = col().w_full().padding(16.0).gap(14.0);

    let targets = state.add_targets();
    if targets.len() > 1 {
        let index = |place: &Place| targets.iter().position(|t| t == place).unwrap_or(0);
        let items = targets
            .iter()
            .enumerate()
            .map(|(i, place)| (i.to_string(), state.name_of(place)))
            .collect();
        let current = index(&adding.to).to_string();
        let places = targets.clone();
        let label = t!("Machine to add the project to");
        body = body.child(crate::settings_view::owned_select(
            kit,
            "add-machine-target",
            &label,
            items,
            current,
            move |state, picked| {
                let place = picked.parse().ok().and_then(|i: usize| places.get(i));
                if let Some(place) = place {
                    state.add_to(place.clone());
                }
            },
        ));
    }

    let mut over = col().w_full().gap(6.0).child(
        text(t!("Clone over"))
            .font(kit.ty.small_medium)
            .color(kit.c.text_base),
    );
    let urls = PROTOCOLS.map(|protocol| clone_url_for(&adding.url, protocol));
    if let [Some(ssh), Some(https)] = urls {
        let current = clone_protocol(&adding.url);
        let current = PROTOCOLS.iter().position(|p| Some(*p) == current);
        over = over.child(
            SegmentedControl::new(&["SSH", "HTTPS"], current)
                .label(t!("Clone protocol"))
                .fit()
                .on_pick(move |state: &mut AppState, i, _| {
                    if let Some(adding) = state.machines_ui.adding.as_mut().filter(|a| !a.busy) {
                        adding.url = if i == 0 { ssh.clone() } else { https.clone() };
                        adding.problem = None;
                    }
                })
                .build(kit),
        );
    }
    body = body.child(over.child(small(adding.url.clone(), kit.c.text_muted)));

    let input = TextInput::new(&adding.folder)
        .label(t!("Folder on {machine}", machine = machine.clone()))
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state
                .machines_ui
                .adding
                .as_mut()
                .expect("the dialog is open")
                .folder
        })
        .on_submit(|state: &mut AppState, _: &mut Tx| state.add_now())
        .build(kit)
        .key("add-machine-folder");
    let label = t!("Folder on {machine}", machine = machine.clone());
    body = body.child(field(kit, label, input));
    if let Some(why) = &adding.problem {
        body = body.child(small(why.clone(), kit.c.danger.fg).role("alert"));
    }

    let action = Button::new(if adding.busy {
        t!("Cloning\u{2026}")
    } else {
        t!("Clone to {machine}", machine = machine)
    })
    .disabled(adding.busy)
    .on_press(AppState::add_now)
    .build(kit)
    .key("add-machine-clone");
    Dialog::new("add-machine-dialog", t!("Add to another machine"))
        .description(t!(
            "Clones {name} there, into a new folder. Files that git ignores are not copied.",
            name = adding.name.clone()
        ))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(body)
        .child(footer(kit, false, close, action))
        .build(kit, overlays);
}
