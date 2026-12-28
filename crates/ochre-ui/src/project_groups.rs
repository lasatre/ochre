//! Checkouts of one repository, on this computer and on the others, are one project (T3's
//! `projectGrouping.ts`). What makes two the same is the address of the remote as each host tells
//! it; a checkout without a remote, or on a host that tells nothing, stays by itself.

use std::collections::{BTreeMap, HashMap};

use ochre_core::{Project, ProjectId};
use ochre_i18n::t;
use ochre_wire::repository_identity::RepositoryIdentity;
use ochre_wire::settings::ProjectGrouping;
use rune::El;
use rune_kit::Kit;

use crate::app::AppState;
use crate::machines::Place;

/// The same project may be here several times: another machine's, or another folder's.
pub(crate) type Group<'a> = Vec<(&'a AppState, &'a Project)>;

pub(crate) fn members(group: &Group) -> Vec<(Place, ProjectId)> {
    let member = |(on, project): &(&AppState, &Project)| (on.place.clone(), project.id.clone());
    group.iter().map(member).collect()
}

fn mode_name(mode: ProjectGrouping) -> String {
    match mode {
        ProjectGrouping::Repository => {
            t!(
                "Group by repository",
                context = "sidebar project grouping mode"
            )
        }
        ProjectGrouping::RepositoryPath => t!(
            "Group by repository path",
            context = "sidebar project grouping mode"
        ),
        ProjectGrouping::Separate => {
            t!("Keep separate", context = "sidebar project grouping mode")
        }
    }
}

const MODES: [(&str, ProjectGrouping); 3] = [
    ("repository", ProjectGrouping::Repository),
    ("repository_path", ProjectGrouping::RepositoryPath),
    ("separate", ProjectGrouping::Separate),
];

impl AppState {
    pub(crate) fn repository_of(&self, project: &ProjectId) -> Option<RepositoryIdentity> {
        if self.is_scratch(project) {
            return None;
        }
        self.client.slices().repositories.get(project).cloned()
    }

    /// What the projects of one group have in common, by the window's settings.
    pub(crate) fn group_key(&self, on: &AppState, project: &ProjectId) -> String {
        let settings = &self.settings;
        let own = settings.project_grouping_overrides.get(project.as_str());
        let mode = own.copied().unwrap_or(settings.project_grouping);
        match on.repository_of(project) {
            Some(repository) if mode != ProjectGrouping::Separate => {
                if mode == ProjectGrouping::Repository || repository.path.is_empty() {
                    repository.key
                } else {
                    // Windows and a Mac do not mind how a folder's letters are written.
                    format!("{}::{}", repository.key, repository.path.to_lowercase())
                }
            }
            _ => format!("{project}{}", crate::owner::tag(&on.place)),
        }
    }

    /// `projects` as groups, each where its first member was.
    pub(crate) fn grouped<'a>(
        &self,
        projects: impl IntoIterator<Item = (&'a AppState, &'a Project)>,
    ) -> Vec<Group<'a>> {
        let mut groups: Vec<Group<'a>> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for (on, project) in projects {
            let index = *at
                .entry(self.group_key(on, &project.id))
                .or_insert(groups.len());
            match groups.get_mut(index) {
                Some(group) => group.push((on, project)),
                None => groups.push(vec![(on, project)]),
            }
        }
        groups
    }

    /// Every project that is the same as this one, itself too.
    pub(crate) fn same_projects(
        &self,
        place: &Place,
        project: &ProjectId,
    ) -> Vec<(Place, ProjectId)> {
        let mut out = vec![(place.clone(), project.clone())];
        let Some(key) = self.at(place).map(|on| self.group_key(on, project)) else {
            return out;
        };
        for on in self.places().iter().filter_map(|place| self.at(place)) {
            for other in crate::projects::pickable(on) {
                let member = (on.place.clone(), other.id.clone());
                if !out.contains(&member) && self.group_key(on, &other.id) == key {
                    out.push(member);
                }
            }
        }
        out
    }

    /// What a group is called: what its projects are, or the repository where they differ.
    pub(crate) fn group_name(group: &Group) -> String {
        let Some((on, first)) = group.first() else {
            return String::new();
        };
        let same =
            |(_, other): &(&AppState, &Project)| other.name.eq_ignore_ascii_case(&first.name);
        if group.iter().all(same) {
            return first.name.clone();
        }
        let repository = on.repository_of(&first.id);
        repository
            .filter(|r| r.path.is_empty() || group.len() > 1)
            .and_then(|r| r.name)
            .unwrap_or_else(|| first.name.clone())
    }

    /// Lists or repositories came from a host: what the sidebar is limited to grows by
    /// the checkouts that turn out to be of the same one.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn regroup_scope(&mut self) {
        let scope = self.all_scope();
        let mut whole = scope.clone();
        for (place, project) in &scope {
            for member in self.same_projects(place, project) {
                if !whole.contains(&member) {
                    whole.push(member);
                }
            }
        }
        if whole.len() != scope.len() {
            self.scope_to(whole);
        }
    }

    /// The host is asked again: a project came or changed.
    pub(crate) fn reread_repositories(&self) {
        let client = self.client.clone();
        self.ask_then(async move { client.refresh().await }, |state, ()| {
            state.lists_changed();
        });
    }

    /// The project of the front machine a new thread in the sidebar's scope goes to, or that of
    /// another machine where this one has none. `None` when the scope is more than one project.
    pub(crate) fn scoped_project(&self) -> Option<(Place, ProjectId)> {
        let scope = self.all_scope();
        let key =
            |(place, id): &(Place, ProjectId)| self.at(place).map(|on| self.group_key(on, id));
        let first = key(scope.first()?)?;
        if !scope
            .iter()
            .all(|member| key(member).as_ref() == Some(&first))
        {
            return None;
        }
        let here = |(place, _): &&(Place, ProjectId)| *place == self.place;
        let at_root = |(_, id): &&(Place, ProjectId)| {
            self.repository_of(id).is_some_and(|r| r.path.is_empty())
        };
        let current = self.default_project();
        let mine = || scope.iter().filter(here);
        mine()
            .find(|(_, id)| current.as_ref() == Some(id))
            .or_else(|| mine().find(at_root))
            .or_else(|| mine().next())
            .or(scope.first())
            .cloned()
    }
}

/// The rule of one project (T3's `CheckoutGroupingSelect`).
pub(crate) fn rule_select(state: &AppState, kit: &Kit, project: &Project) -> El {
    let overrides: &BTreeMap<String, ProjectGrouping> = &state.settings.project_grouping_overrides;
    let id = project.id.as_str().to_owned();
    let current = overrides.get(&id).copied();
    let name_of = |mode: ProjectGrouping| {
        let found = MODES.iter().find(|(_, m)| *m == mode);
        found.map_or("inherit", |(name, _)| *name)
    };
    let mut items = vec![(
        "inherit".to_owned(),
        t!(
            "Default ({mode})",
            mode = mode_name(state.settings.project_grouping)
        ),
    )];
    items.extend(MODES.map(|(name, mode)| (name.to_owned(), mode_name(mode))));
    crate::settings_view::owned_select(
        kit,
        "settings-project-grouping",
        &t!("Grouping rule"),
        items,
        current.map_or("inherit", name_of).to_owned(),
        move |state, picked| {
            let overrides = &mut state.settings.project_grouping_overrides;
            match MODES.iter().find(|(name, _)| *name == picked) {
                Some((_, mode)) => overrides.insert(id.clone(), *mode),
                None => overrides.remove(&id),
            };
            state.save_settings();
        },
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "project_groups_tests.rs"]
mod tests;
