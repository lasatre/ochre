//! The Welcome page's Projects band, after T3's `FindProjectsSection`, `ProjectsSection` and
//! `useProjectImport` (WelcomePage.tsx) with `projectImport.logic.ts` and `welcomeState.ts`:
//! ask before reading agent history, list the folders the user worked in, let them pick, then
//! bring the picks in as projects with their recent threads when Start is pressed. Ochre adds
//! one row of its own, "Bring in your T3 Code projects", for a T3 Code install on this computer.

use ochre_i18n::{Msg, jsx, msg, t};
use std::collections::{HashMap, HashSet};

use ochre_core::{ProjectId, ProviderKind};
use ochre_wire::agent_sessions::{AgentSessionCandidate, AgentSessionScan};
use ochre_wire::usage::Provider;
use rune::{El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Kit};
use serde::{Deserialize, Serialize};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::platform::Platform;
use crate::view::glyph;
use crate::welcome::{band, icon_slot};

const RECENT_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MIN_DEFAULT_THREADS: usize = 3;
const SCAN_LIMIT_MESSAGE: Msg =
    msg!("Scan limit reached. Some projects or conversations may be missing.");
const OTHER_GROUP: &str = "welcome-other-folders";

// -- stored selection ---------------------------------------------------------------------------

/// T3's `WelcomeImportSelection`: a computer's project choices, kept until setup finishes so a
/// visit to Settings or a restart during setup keeps them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Stored {
    /// Projects listed when the selection changed; projects found later get the defaults.
    pub(crate) known_keys: Vec<String>,
    pub(crate) keys: Vec<String>,
    /// Unchecking the main box also leaves out projects found later, until it is checked again.
    pub(crate) opted_out: bool,
}

fn selection_file(home: &std::path::Path) -> std::path::PathBuf {
    home.join("welcome-import-selection.json")
}

fn load_selection(platform: &dyn Platform) -> Option<Stored> {
    serde_json::from_slice(&platform.read(&selection_file(platform.data_dir())).ok()?).ok()
}

// -- what the page keeps ------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) pending: bool,
    pub(crate) data: Option<AgentSessionScan>,
    pub(crate) error: Option<String>,
    /// Counts scans, so an answer to an older one is dropped.
    pub(crate) seq: u64,
}

/// The Projects band's state while Welcome is open.
pub(crate) struct Band {
    /// The user asked (or a stored selection or Settings did): agent history may be read.
    pub(crate) requested: bool,
    /// "Review all" is open.
    pub(crate) reviewing: bool,
    pub(crate) scan: Scan,
    pub(crate) selection: Option<Stored>,
    /// The "Also show my usage stats" box.
    pub(crate) include_usage: bool,
    pub(crate) importing: bool,
    /// Groups the user flipped from their default (repositories open, other folders closed).
    pub(crate) flipped: HashSet<String>,
    /// Start came before the scan loaded: saved picks stay, such as an import cut short.
    pub(crate) keep_choices: bool,
    /// T3 Code's database is on this computer.
    pub(crate) t3_found: bool,
}

impl Default for Band {
    fn default() -> Self {
        Band {
            requested: false,
            reviewing: false,
            scan: Scan::default(),
            selection: None,
            include_usage: true,
            importing: false,
            flipped: HashSet::new(),
            keep_choices: false,
            t3_found: false,
        }
    }
}

// -- selection rules (T3's projectImport.logic.ts) ----------------------------------------------

/// `normalizeProjectPathForComparison`: separators folded, no trailing one, case-insensitive on
/// Windows.
fn normalize(path: &str) -> String {
    let s = path.trim().trim_end_matches(['/', '\\']).replace('\\', "/");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// `isNewOnboardingProject`: the folder is not a project yet, by the scan's own match or by a
/// project with the same root (the scan can be old).
pub(crate) fn is_new(candidate: &AgentSessionCandidate, roots: &HashSet<String>) -> bool {
    if candidate.project_id.is_some() {
        return false;
    }
    let path = normalize(&candidate.path);
    path.is_empty() || !roots.contains(&path)
}

/// `partitionOnboardingProjects`' recent: a git repository with at least three threads, active
/// in the last 30 days.
pub(crate) fn is_recent(candidate: &AgentSessionCandidate, now_ms: i64) -> bool {
    if candidate.git.is_none() || candidate.thread_count < MIN_DEFAULT_THREADS {
        return false;
    }
    let Some(at) = candidate
        .last_active_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.timestamp_millis())
    else {
        return false;
    };
    at >= now_ms - RECENT_WINDOW_MS && at <= now_ms
}

/// What the page shows and Start imports, from the scan and the stored picks.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Model {
    /// Candidates that are not projects yet.
    pub(crate) new: HashSet<String>,
    /// What the main box checks.
    pub(crate) default_keys: Vec<String>,
    /// The picked paths, in list order.
    pub(crate) selected: Vec<String>,
    /// The partly-picked look of the main box.
    pub(crate) partial: bool,
}

pub(crate) fn model(
    candidates: &[AgentSessionCandidate],
    roots: &HashSet<String>,
    now_ms: i64,
    stored: Option<&Stored>,
) -> Model {
    let new: HashSet<String> = candidates
        .iter()
        .filter(|c| is_new(c, roots))
        .map(|c| c.path.clone())
        .collect();
    let recent: Vec<&AgentSessionCandidate> = candidates
        .iter()
        .filter(|c| new.contains(&c.path) && is_recent(c, now_ms))
        .collect();
    let fresh: Vec<&AgentSessionCandidate> = candidates
        .iter()
        .filter(|c| new.contains(&c.path))
        .collect();
    // Checking the box picks recent new projects, else any new ones, else everything listed.
    let default_keys: Vec<String> = if !recent.is_empty() {
        recent.iter().map(|c| c.path.clone()).collect()
    } else if !fresh.is_empty() {
        fresh.iter().map(|c| c.path.clone()).collect()
    } else {
        candidates.iter().map(|c| c.path.clone()).collect()
    };
    let recent_keys: HashSet<&str> = recent.iter().map(|c| c.path.as_str()).collect();
    let known: HashSet<&str> = stored
        .map(|s| s.known_keys.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let picked: HashSet<&str> = stored
        .map(|s| s.keys.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let selected: Vec<String> = if stored.is_some_and(|s| s.opted_out) {
        Vec::new()
    } else {
        candidates
            .iter()
            .filter(|c| {
                let key = c.path.as_str();
                if known.contains(key) {
                    picked.contains(key)
                } else {
                    recent_keys.contains(key)
                }
            })
            .map(|c| c.path.clone())
            .collect()
    };
    let is_default = selected.len() == default_keys.len()
        && default_keys.iter().all(|key| selected.contains(key));
    let partial = !selected.is_empty() && selected.len() < candidates.len() && !is_default;
    Model {
        new,
        default_keys,
        selected,
        partial,
    }
}

/// A group's box: all picked, some picked.
pub(crate) fn tri(selected: usize, total: usize) -> (bool, bool) {
    (
        total > 0 && selected == total,
        selected > 0 && selected < total,
    )
}

/// One repository: candidates sharing a remote (or a path), as `OnboardingProjectGroup`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) key: String,
    pub(crate) label: String,
    /// Indexes into the scan's candidates.
    pub(crate) members: Vec<usize>,
    pub(crate) thread_count: usize,
    pub(crate) last_active_at: Option<String>,
}

/// `groupOnboardingProjects`: repositories by last activity (then name), and the folders that
/// are not git repositories.
pub(crate) fn group(candidates: &[AgentSessionCandidate]) -> (Vec<Group>, Vec<usize>) {
    let mut groups: Vec<Group> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut other = Vec::new();
    for (index, c) in candidates.iter().enumerate() {
        let Some(git) = &c.git else {
            other.push(index);
            continue;
        };
        let key = match &git.remote_key {
            Some(remote) => format!("remote:{remote}"),
            None => format!("path:{}", c.path),
        };
        match at.get(&key) {
            Some(&i) => {
                let g = &mut groups[i];
                g.members.push(index);
                g.thread_count += c.thread_count;
                if g.last_active_at < c.last_active_at {
                    g.last_active_at.clone_from(&c.last_active_at);
                }
            }
            None => {
                at.insert(key.clone(), groups.len());
                groups.push(Group {
                    key,
                    label: git.repository.clone().unwrap_or_else(|| c.title.clone()),
                    members: vec![index],
                    thread_count: c.thread_count,
                    last_active_at: c.last_active_at.clone(),
                });
            }
        }
    }
    groups.sort_by(|l, r| match (&l.last_active_at, &r.last_active_at) {
        (a, b) if a == b => l.label.to_lowercase().cmp(&r.label.to_lowercase()),
        (None, _) => std::cmp::Ordering::Greater,
        (_, None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => b.cmp(a),
    });
    (groups, other)
}

/// `splitOnboardingProjectPath`: the folder's name and what comes before it, separator kept.
pub(crate) fn split_path(path: &str) -> (String, String) {
    let bytes = path.as_bytes();
    let sep = |b: u8| b == b'/' || b == b'\\';
    let drive_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2..].iter().all(|b| sep(*b));
    // `\\host\share` and nothing more (trailing separators allowed).
    let unc_root = bytes.len() > 2
        && sep(bytes[0])
        && sep(bytes[1])
        && !sep(bytes[2])
        && {
            let rest = path[2..].trim_end_matches(['/', '\\']);
            let mut parts = rest.split(['/', '\\']);
            matches!((parts.next(), parts.next(), parts.next()), (Some(h), Some(sh), None) if !h.is_empty() && !sh.is_empty())
        };
    if drive_root || unc_root {
        return (path.to_owned(), String::new());
    }
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return (path.to_owned(), String::new());
    }
    match trimmed.rfind(['/', '\\']) {
        None => (trimmed.to_owned(), String::new()),
        Some(i) => (trimmed[i + 1..].to_owned(), trimmed[..=i].to_owned()),
    }
}

/// The age column: `now` under a minute, then 5m, 3h, 2d.
pub(crate) fn age(at: Option<&str>, now_ms: i64) -> String {
    let Some(at) = at.and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok()) else {
        return String::new();
    };
    let seconds = (now_ms - at.timestamp_millis()).max(0) / 1000;
    let minutes = seconds / 60;
    if seconds < 60 {
        t!("now", context = "relative time")
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if minutes < 60 * 24 {
        format!("{}h", minutes / 60)
    } else {
        format!("{}d", minutes / 60 / 24)
    }
}

fn threads_imported(count: usize) -> String {
    t!(
        "{count, plural, one {Imported {count} thread.} other {Imported {count} threads.}}",
        count = count
    )
}

fn could_not_import(count: usize) -> String {
    t!(
        "{count, plural, one {{count} thread could not be imported.} other {{count} threads could not be imported.}}",
        count = count
    )
}

/// What an import did, per candidate in the order picked.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) results: Vec<CandidateResult>,
}

#[derive(Debug)]
pub(crate) struct CandidateResult {
    pub(crate) project: Option<ProjectId>,
    pub(crate) imported: usize,
    pub(crate) skipped: usize,
    /// The project or the import call failed.
    pub(crate) failed: bool,
}

impl CandidateResult {
    fn complete(&self) -> bool {
        !self.failed && self.project.is_some() && self.skipped == 0
    }
}

impl Outcome {
    pub(crate) fn imported(&self) -> usize {
        self.results.iter().map(|r| r.imported).sum()
    }

    pub(crate) fn skipped(&self) -> usize {
        self.results.iter().map(|r| r.skipped).sum()
    }

    /// The warning toast's sentences, when some history did not come in.
    pub(crate) fn warning(&self) -> Option<String> {
        if self.results.iter().filter(|r| r.complete()).count() >= self.results.len() {
            return None;
        }
        let (imported, skipped) = (self.imported(), self.skipped());
        Some(if imported > 0 && skipped > 0 {
            format!(
                "{} {}",
                threads_imported(imported),
                could_not_import(skipped)
            )
        } else if skipped > 0 {
            could_not_import(skipped)
        } else if imported > 0 {
            t!(
                "{count, plural, one {Imported {count} thread. Some thread history could not be imported.} other {Imported {count} threads. Some thread history could not be imported.}}",
                count = imported
            )
        } else {
            t!("Could not import thread history.")
        })
    }

    /// `resolveOnboardingLandingProject`: the first picked project that got threads, else the
    /// first that finished.
    pub(crate) fn landing(&self) -> Option<ProjectId> {
        let with_threads = self
            .results
            .iter()
            .find(|r| r.imported > 0 && r.project.is_some());
        with_threads
            .or_else(|| self.results.iter().find(|r| r.complete()))
            .and_then(|r| r.project.clone())
    }
}

// -- reading the page's state -------------------------------------------------------------------

impl AppState {
    /// The agents whose history is read, named for the copy ("Claude Code and Codex"); `None`
    /// when none is turned on, which leaves the band out.
    pub(crate) fn welcome_sources(&self) -> Option<String> {
        let names: Vec<String> = SOURCES
            .into_iter()
            .filter(|p| self.settings.provider(*p).enabled)
            .map(|p| p.label().to_owned())
            .collect();
        (!names.is_empty()).then(|| crate::pr_reactions::conjunction(&names))
    }

    fn welcome_roots(&self) -> HashSet<String> {
        self.projects.iter().map(|p| normalize(&p.root)).collect()
    }

    fn welcome_model(&self) -> Option<Model> {
        let band = &self.welcome.as_deref()?.projects;
        let data = band.scan.data.as_ref()?;
        Some(model(
            &data.candidates,
            &self.welcome_roots(),
            crate::view::now_millis(),
            band.selection.as_ref(),
        ))
    }

    /// The counts the Start button's label needs: picked projects and picked new ones.
    pub(crate) fn welcome_counts(&self) -> (usize, usize) {
        if self.welcome_sources().is_none() {
            return (0, 0);
        }
        self.welcome_model().map_or((0, 0), |m| {
            let new = m.selected.iter().filter(|p| m.new.contains(*p)).count();
            (m.selected.len(), new)
        })
    }

    pub(crate) fn welcome_importing(&self) -> bool {
        self.welcome
            .as_deref()
            .is_some_and(|p| p.projects.importing)
    }

    fn band_mut(&mut self) -> Option<&mut Band> {
        self.welcome.as_deref_mut().map(|p| &mut p.projects)
    }

    // -- opening ------------------------------------------------------------------------------

    /// Called when Welcome opens: a stored selection or Settings' shortcut reads history at once.
    pub(crate) fn welcome_projects_open(&mut self, review: bool) {
        let stored = load_selection(&*self.platform);
        self.import_status = None;
        self.call_then::<ochre_wire::method::T3DatabaseFound>(
            ochre_wire::Empty {},
            |state, found| {
                if let Some(band) = state.band_mut() {
                    band.t3_found = found.is_ok_and(|f| f.found);
                }
            },
        );
        let Some(band) = self.band_mut() else {
            return;
        };
        band.requested = stored.is_some() || review;
        band.reviewing = review;
        band.selection = stored;
        if band.requested {
            self.welcome_scan();
        }
    }

    // -- scanning -----------------------------------------------------------------------------

    pub(crate) fn welcome_scan(&mut self) {
        if self.welcome_sources().is_none() {
            return;
        }
        let Some(band) = self.band_mut() else {
            return;
        };
        band.scan.pending = true;
        band.scan.seq += 1;
        let seq = band.scan.seq;
        let client = self.client.clone();
        self.spawn_message(async move {
            Incoming::WelcomeScan {
                seq,
                result: client
                    .call::<ochre_wire::method::AgentSessionsScan>(ochre_wire::Empty {})
                    .await
                    .map_err(|e| crate::client_calls::engine_text(&e)),
            }
        });
    }

    pub(crate) fn welcome_scanned(&mut self, seq: u64, result: Result<AgentSessionScan, String>) {
        let Some(band) = self.band_mut() else {
            return;
        };
        if seq != band.scan.seq {
            return;
        }
        band.scan.pending = false;
        match result {
            Ok(data) => {
                band.scan.data = Some(data);
                band.scan.error = None;
            }
            Err(error) => band.scan.error = Some(error),
        }
    }

    /// "Find my projects": reads history, and grants usage access where the box is checked and
    /// nothing was answered yet.
    pub(crate) fn welcome_find(&mut self) {
        let Some(band) = self.band_mut() else {
            return;
        };
        let include = band.include_usage;
        band.requested = true;
        self.welcome_scan();
        let unanswered: Vec<(Provider, bool)> = [
            (ProviderKind::ClaudeCode, Provider::Claude),
            (ProviderKind::Codex, Provider::Codex),
        ]
        .into_iter()
        .filter(|(kind, usage)| {
            self.settings.provider(*kind).enabled
                && !self.settings.usage_access.contains_key(usage.key())
        })
        .map(|(_, usage)| (usage, true))
        .collect();
        if !include || unanswered.is_empty() {
            return;
        }
        self.answer_usage(unanswered, |state, saved| match saved {
            Ok(()) => state.reread_settings(|_| {}),
            // Discovery goes ahead either way; Usage asks again.
            Err(error) => state.toast(
                t!("Could not save usage access"),
                Some(error),
                true,
                ochre_wire::source_control::Cta::None,
            ),
        });
    }

    // -- picking ------------------------------------------------------------------------------

    fn welcome_candidates(&self) -> Vec<AgentSessionCandidate> {
        self.welcome
            .as_deref()
            .and_then(|p| p.projects.scan.data.as_ref())
            .map(|d| d.candidates.clone())
            .unwrap_or_default()
    }

    /// `setSelectedKeys`: stores the picks with the projects listed now.
    fn welcome_set_picks(&mut self, keys: Vec<String>, opted_out: bool) {
        let known: Vec<String> = self
            .welcome_candidates()
            .into_iter()
            .map(|c| c.path)
            .collect();
        let stored = Stored {
            known_keys: known,
            keys,
            opted_out,
        };
        // The page keeps its own copy, so a failed write cannot undo a choice.
        if let Ok(json) = serde_json::to_vec(&stored) {
            let _ = self
                .platform
                .write(&selection_file(self.platform.data_dir()), &json);
        }
        if let Some(band) = self.band_mut() {
            band.selection = Some(stored);
        }
    }

    /// The main box: picks the default set, or nothing and opts out of later finds.
    fn welcome_toggle_main(&mut self) {
        let Some(m) = self.welcome_model() else {
            return;
        };
        if m.selected.is_empty() {
            self.welcome_set_picks(m.default_keys, false);
        } else {
            self.welcome_set_picks(Vec::new(), true);
        }
    }

    fn welcome_set_keys(&mut self, keys: &[String], checked: bool) {
        let Some(m) = self.welcome_model() else {
            return;
        };
        let mut next = m.selected;
        for key in keys {
            if checked {
                if !next.contains(key) {
                    next.push(key.clone());
                }
            } else {
                next.retain(|k| k != key);
            }
        }
        self.welcome_set_picks(next, false);
    }

    fn welcome_select_all(&mut self) {
        let all = self
            .welcome_candidates()
            .into_iter()
            .map(|c| c.path)
            .collect();
        self.welcome_set_picks(all, false);
    }

    fn welcome_flip_group(&mut self, key: &str) {
        if let Some(band) = self.band_mut()
            && !band.flipped.remove(key)
        {
            band.flipped.insert(key.to_owned());
        }
    }

    fn welcome_toggle_review(&mut self) {
        if let Some(band) = self.band_mut() {
            band.reviewing = !band.reviewing;
        }
    }

    // -- starting -----------------------------------------------------------------------------

    /// Start: imports the picked projects one after the other off the UI thread, then finishes
    /// setup and lands in the first project that got threads. With no pick, finishes at once.
    pub(crate) fn welcome_start(&mut self) {
        if self.welcome_importing() {
            return;
        }
        let picked = if self.welcome_sources().is_some() {
            self.welcome_model().map(|m| m.selected).unwrap_or_default()
        } else {
            Vec::new()
        };
        let candidates = self.welcome_candidates();
        if let Some(band) = self.band_mut() {
            band.keep_choices = band.scan.data.is_none();
        }
        if picked.is_empty() {
            self.welcome_finish(None, None, 0);
            return;
        }
        // Stored now, so after a restart mid-import these stay checked even once they exist.
        self.welcome_set_picks(picked.clone(), false);
        if let Some(band) = self.band_mut() {
            band.importing = true;
        }
        let jobs: Vec<AgentSessionCandidate> = picked
            .iter()
            .filter_map(|path| candidates.iter().find(|c| &c.path == path).cloned())
            .collect();
        let client = self.client.clone();
        self.spawn_message(async move {
            let mut outcome = Outcome::default();
            for candidate in jobs {
                let mut result = CandidateResult {
                    project: None,
                    imported: 0,
                    skipped: 0,
                    failed: false,
                };
                let project = match candidate.project_id.clone() {
                    Some(id) => Ok(id),
                    // An existing project of this folder is reused; a missing folder is not
                    // created.
                    None => client
                        .call::<ochre_wire::method::ProjectCreate>(
                            ochre_wire::projects::CreateParams {
                                name: candidate.title.clone(),
                                root: candidate.path.clone(),
                                create_folder: false,
                            },
                        )
                        .await
                        .map(|created| created.project_id),
                };
                match project {
                    Ok(id) => {
                        result.project = Some(id.clone());
                        match client
                            .call::<ochre_wire::method::AgentSessionsImport>(
                                ochre_wire::agent_sessions::ImportParams {
                                    project_id: id.clone(),
                                    expected_root: Some(candidate.path.clone()),
                                },
                            )
                            .await
                        {
                            Ok(done) => {
                                result.imported = done.imported_count;
                                result.skipped = done.skipped_count;
                            }
                            Err(_) => result.failed = true,
                        }
                    }
                    Err(_) => result.failed = true,
                }
                outcome.results.push(result);
            }
            Incoming::WelcomeImported(Box::new(outcome))
        });
    }

    pub(crate) fn welcome_imported(&mut self, outcome: Outcome) {
        let nothing_new = outcome.imported() == 0 && outcome.warning().is_none();
        let landing = outcome.landing();
        let warning = outcome.warning();
        self.welcome_finish(landing, warning, outcome.imported());
        if nothing_new {
            self.toast(
                t!("Nothing new to import."),
                None,
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    /// T3's `finish`: saves that setup is done, opens a new thread in `landing` (or goes home),
    /// forgets the picks unless Start came before the scan loaded, and reports the import.
    fn welcome_finish(
        &mut self,
        landing: Option<ProjectId>,
        warning: Option<String>,
        imported: usize,
    ) {
        self.try_complete_onboarding(move |state, saved| {
            if !saved {
                if let Some(band) = state.band_mut() {
                    band.importing = false;
                }
                state.toast(
                    t!("Could not finish setup"),
                    Some(t!("Your settings could not be saved. Try again.")),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
                return;
            }
            let keep = state
                .welcome
                .as_deref()
                .is_some_and(|p| p.projects.keep_choices);
            state.welcome_end_terminal();
            state.welcome = None;
            if !keep {
                let _ = state
                    .platform
                    .remove_file(&selection_file(state.platform.data_dir()));
            }
            state.refresh();
            if let Some(project) = landing {
                state.new_thread(project);
            }
            if let Some(warning) = warning {
                state.toast(
                    t!("Some history was not imported"),
                    Some(warning),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            } else if imported > 0 {
                state.toast(
                    t!(
                        "{count, plural, one {Imported {count} thread} other {Imported {count} threads}}",
                        count = imported
                    ),
                    None,
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
        });
    }
}

// -- view ---------------------------------------------------------------------------------------

fn description(kit: &Kit, line: String) -> El {
    text(line).font(kit.ty.small).color(kit.c.text_muted).wrap()
}

/// A band row: its icon, a title with a line under it, and a trailing control.
pub(crate) fn lead_row(
    kit: &Kit,
    key: &'static str,
    icon: &'static rune::Icon,
    title: &str,
    line: String,
    control: El,
) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(40.0)
        .py(4.0)
        .gap(12.0)
        .center_y()
        .child(icon_slot(glyph(icon, 16.0, kit.c.text_muted)))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title.to_owned())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .wrap(),
                )
                .child(description(kit, line)),
        )
        .child(control)
}

fn find_rows(state: &AppState, kit: &Kit, sources: &str) -> Vec<El> {
    let band = &state.welcome.as_deref().map(|p| &p.projects);
    let (include, busy) = band.map_or((true, false), |b| (b.include_usage, b.importing));
    let find = Button::new(jsx!("Find my projects"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .disabled(busy)
        .on_press(|state: &mut AppState| state.welcome_find())
        .build(kit)
        .key("welcome-find-projects");
    let usage = row()
        .w_full()
        .py(4.0)
        .pl(32.0)
        .gap(12.0)
        .center_y()
        .child(icon_slot(
            Checkbox::new(include)
                .label(t!("Also show my usage stats from these agents"))
                .hide_label()
                .disabled(busy)
                .on_toggle(|state: &mut AppState| {
                    if let Some(band) = state.band_mut() {
                        band.include_usage = !band.include_usage;
                    }
                })
                .build(kit)
                .key("welcome-usage-access"),
        ))
        .child(
            text(jsx!("Also show my usage stats from these agents, which can read their sign-in to check limits"))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    vec![
        lead_row(
            kit,
            "welcome-find-row",
            &icons::FOLDER_SEARCH,
            &jsx!("Bring in your projects"),
            t!(
                "Ochre can read your {sources} session history to find the folders you worked in, and their git remotes.",
                sources = sources
            ),
            find,
        ),
        usage,
    ]
}

fn retry(kit: &Kit, key: &'static str) -> El {
    Button::new(jsx!("Retry"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .on_press(|state: &mut AppState| state.welcome_scan())
        .build(kit)
        .key(key)
}

fn alert(kit: &Kit, line: String, key: &'static str, tall: bool) -> El {
    row()
        .key(key)
        .role("alert")
        .label(line.clone())
        .w_full()
        .min_h(if tall { 40.0 } else { 32.0 })
        .gap(12.0)
        .center_y()
        .child(
            text(line)
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(retry(kit, "welcome-projects-retry"))
}

fn note(kit: &Kit, line: &str, tall: bool) -> El {
    text(line.to_owned())
        .font(if tall {
            kit.ty.small.lh(40.0)
        } else {
            kit.ty.small
        })
        .color(kit.c.text_muted)
        .wrap()
}

fn projects_rows(state: &AppState, kit: &Kit, sources: &str) -> Vec<El> {
    let Some(band) = state.welcome.as_deref().map(|p| &p.projects) else {
        return Vec::new();
    };
    let empty = Vec::new();
    let candidates = band
        .scan
        .data
        .as_ref()
        .map_or(&empty, |data| &data.candidates);
    if band.scan.pending && candidates.is_empty() {
        return vec![
            text(t!(
                "Looking for projects in your {sources} history…",
                sources = sources
            ))
            .font(kit.ty.ui.lh(40.0))
            .color(kit.c.text_muted),
        ];
    }
    if let Some(error) = band.scan.error.as_ref().filter(|_| candidates.is_empty()) {
        return vec![alert(
            kit,
            t!("Could not check projects. {error}", error = error.clone()),
            "welcome-projects-error",
            true,
        )];
    }
    let truncated = band.scan.data.as_ref().is_some_and(|d| d.truncated);
    if candidates.is_empty() {
        return if truncated {
            vec![note(kit, &SCAN_LIMIT_MESSAGE.text(), true)]
        } else {
            vec![note(
                kit,
                &t!(
                    "No projects found in your {sources} history.",
                    sources = sources
                ),
                true,
            )]
        };
    }
    let Some(m) = state.welcome_model() else {
        return Vec::new();
    };
    let busy = band.importing;
    let selected = m.selected.len();
    let title = if selected > 0 {
        t!(
            "{count, plural, one {Import {count} project and their threads} other {Import {count} projects and their threads}}",
            count = selected
        )
    } else {
        t!("Import projects and their threads")
    };
    let main = Checkbox::new(selected > 0)
        .indeterminate(m.partial)
        .label(title.clone())
        .hide_label()
        .disabled(busy)
        .on_toggle(|state: &mut AppState| state.welcome_toggle_main())
        .build(kit)
        .key("welcome-projects-main");
    let review = if band.reviewing {
        t!("Hide")
    } else {
        t!(
            "{count, plural, one {Review all {count}} other {Review all {count}}}",
            count = candidates.len()
        )
    };
    let header = row()
        .w_full()
        .min_h(40.0)
        .py(4.0)
        .gap(12.0)
        .center_y()
        .child(icon_slot(main))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(description(
                    kit,
                    t!("From your {sources} history", sources = sources),
                )),
        )
        .child(
            row()
                .key("welcome-projects-toggle")
                .role("button")
                .label(review.clone())
                .focusable(true)
                .h(24.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .expanded(band.reviewing)
                .on_press(|state: &mut AppState| state.welcome_toggle_review())
                .child(text(review).font(kit.ty.small).color(kit.c.text_muted))
                .child(glyph(
                    if band.reviewing {
                        &icons::CHEVRON_UP
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    14.0,
                    kit.c.text_muted,
                )),
        );
    let mut rows = vec![header];
    if band.reviewing {
        rows.push(review_panel(kit, band, candidates, &m, busy));
    }
    if truncated {
        rows.push(note(kit, &SCAN_LIMIT_MESSAGE.text(), false).pl(32.0));
    }
    if let Some(error) = &band.scan.error {
        rows.push(
            alert(
                kit,
                t!("Could not check projects again. {error}", error = error),
                "welcome-projects-error",
                false,
            )
            .pl(32.0),
        );
    }
    rows
}

fn review_panel(
    kit: &Kit,
    band: &Band,
    candidates: &[AgentSessionCandidate],
    m: &Model,
    busy: bool,
) -> El {
    let total = candidates.len();
    let selected = m.selected.len();
    let small = |label: String, key: &'static str, off: bool, on: fn(&mut AppState)| {
        Button::new(label)
            .control_size(ControlSize::Mini)
            .variant(ButtonVariant::Ghost)
            .disabled(off || busy)
            .on_press(on)
            .build(kit)
            .key(key)
    };
    let controls = row()
        .w_full()
        .px(8.0)
        .gap(12.0)
        .center_y()
        .child(
            text(t!(
                "{selected, plural, one {{selected} of {total} selected} other {{selected} of {total} selected}}",
                selected = selected,
                total = total
            ))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(small(
                    jsx!("Select all"),
                    "welcome-projects-all",
                    selected == total,
                    |state| state.welcome_select_all(),
                ))
                .child(small(
                    jsx!("Select none"),
                    "welcome-projects-none",
                    selected == 0,
                    |state| state.welcome_set_picks(Vec::new(), false),
                )),
        );
    let now = crate::view::now_millis();
    let (repositories, other) = group(candidates);
    let picked: HashSet<&str> = m.selected.iter().map(String::as_str).collect();
    let mut list = col().w_full().gap(2.0).pr(12.0);
    for g in &repositories {
        list = list.child(repository(kit, band, candidates, g, &picked, now, busy));
    }
    if !other.is_empty() {
        list = list.child(other_folders(
            kit, band, candidates, &other, &picked, now, busy,
        ));
    }
    col()
        .key("welcome-projects-review")
        .w_full()
        .mt(4.0)
        .gap(4.0)
        .child(controls)
        .child(
            col()
                .key("welcome-projects-list")
                .w_full()
                .max_h(320.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
}

/// The agents whose saved sessions can be brought in.
const SOURCES: [ProviderKind; 2] = [ProviderKind::ClaudeCode, ProviderKind::Codex];

/// A thread count and age, right-aligned, after an icon for each agent the sessions are from.
fn meta(kit: &Kit, sources: &[ProviderKind], threads: usize, at: Option<&str>, now: i64) -> El {
    let style = kit.ty.small;
    let mut r = row().gap(4.0).center_y();
    for source in SOURCES {
        r = r.child(if sources.contains(&source) {
            icon_slot(source_icon(source)).size(16.0, 16.0)
        } else {
            el().size(16.0, 16.0)
        });
    }
    r.child(
        row().w(40.0).justify_end().child(
            text(threads.to_string())
                .font(style)
                .color(kit.c.text_muted),
        ),
    )
    .child(
        row()
            .w(36.0)
            .justify_end()
            .child(text(age(at, now)).font(style).color(kit.c.text_muted)),
    )
}

fn source_icon(source: ProviderKind) -> El {
    let (icon, tint) = crate::model_picker::provider_icon(source);
    rune::icon(icon, 12.0).color(tint).label(source.label())
}

fn box_for(
    kit: &Kit,
    checked: bool,
    partial: bool,
    busy: bool,
    label: String,
    key: String,
    toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    icon_slot(
        Checkbox::new(checked)
            .indeterminate(partial)
            .label(label)
            .hide_label()
            .disabled(busy)
            .on_toggle(toggle)
            .build(kit)
            .key(key),
    )
}

fn path_text(kit: &Kit, path: &str, muted: bool) -> El {
    let (name, parent) = split_path(path);
    let style = TextStyle::new(if muted { 10.0 } else { 11.0 }, 400.0).mono();
    let color = if muted {
        kit.c.text_muted
    } else {
        kit.c.text_base
    };
    let mut r = row().min_w(0.0).shrink().center_y();
    if !parent.is_empty() {
        r = r.child(
            text(parent)
                .font(style)
                .color(color)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    }
    r.child(text(name).font(style).color(color).truncate())
}

#[expect(clippy::too_many_arguments, reason = "one row's view inputs")]
fn candidate_row(
    kit: &Kit,
    candidates: &[AgentSessionCandidate],
    index: usize,
    label: Option<&str>,
    nested: bool,
    picked: &HashSet<&str>,
    now: i64,
    busy: bool,
) -> El {
    let c = &candidates[index];
    let checked = picked.contains(c.path.as_str());
    let toggle = {
        let path = c.path.clone();
        move |state: &mut AppState| state.welcome_set_keys(std::slice::from_ref(&path), !checked)
    };
    let press = {
        let path = c.path.clone();
        move |state: &mut AppState| {
            if !busy {
                state.welcome_set_keys(std::slice::from_ref(&path), !checked)
            }
        }
    };
    let mut body = row()
        .key(format!("welcome-candidate-{index}-row"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .help(c.path.clone())
        .on_press(press);
    if let Some(label) = label {
        body = body.child(
            text(label.to_owned())
                .font(kit.ty.ui_medium.lh(20.0))
                .color(kit.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    }
    body = body
        .child(path_text(kit, &c.path, label.is_some()).grow(1.0))
        .child(meta(
            kit,
            if nested { &[] } else { &c.sources },
            c.thread_count,
            c.last_active_at.as_deref(),
            now,
        ));
    row()
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .pl(if nested { 32.0 } else { 8.0 })
        .gap(10.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(box_for(
            kit,
            checked,
            false,
            busy,
            t!("Import {path}", path = c.path.clone()),
            format!("welcome-candidate-{index}"),
            toggle,
        ))
        .child(body)
}

#[expect(clippy::too_many_arguments, reason = "one header's view inputs")]
fn group_header(
    kit: &Kit,
    key: String,
    title: El,
    keys: Vec<String>,
    picked: &HashSet<&str>,
    open: bool,
    busy: bool,
    trailing: El,
) -> El {
    let count = keys.iter().filter(|k| picked.contains(k.as_str())).count();
    let (checked, partial) = tri(count, keys.len());
    let flip_key = key.clone();
    let toggle_keys = keys;
    row()
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(box_for(
            kit,
            checked,
            partial,
            busy,
            t!("Import all in this group"),
            format!("{key}-check"),
            move |state: &mut AppState| state.welcome_set_keys(&toggle_keys, !checked),
        ))
        .child(
            row()
                .key(key.clone())
                .role("button")
                .expanded(open)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .on_press(move |state: &mut AppState| state.welcome_flip_group(&flip_key))
                .child(glyph(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.0,
                    kit.c.text_muted,
                ))
                .child(title)
                .child(trailing),
        )
}

fn repository(
    kit: &Kit,
    band: &Band,
    candidates: &[AgentSessionCandidate],
    g: &Group,
    picked: &HashSet<&str>,
    now: i64,
    busy: bool,
) -> El {
    if let [only] = g.members.as_slice() {
        return candidate_row(
            kit,
            candidates,
            *only,
            Some(&g.label),
            false,
            picked,
            now,
            busy,
        );
    }
    let open = !band.flipped.contains(&g.key);
    let keys: Vec<String> = g
        .members
        .iter()
        .map(|i| candidates[*i].path.clone())
        .collect();
    let sources: Vec<ProviderKind> = g
        .members
        .iter()
        .flat_map(|i| candidates[*i].sources.iter().copied())
        .collect();
    let header = group_header(
        kit,
        format!("welcome-group-{}", g.members[0]),
        text(g.label.clone())
            .font(kit.ty.ui_medium.lh(20.0))
            .color(kit.c.text_base)
            .truncate()
            .shrink()
            .min_w(0.0),
        keys,
        picked,
        open,
        busy,
        row().grow(1.0).justify_end().child(meta(
            kit,
            &sources,
            g.thread_count,
            g.last_active_at.as_deref(),
            now,
        )),
    );
    let mut out = col().w_full().child(header);
    if open {
        for index in &g.members {
            out = out.child(candidate_row(
                kit, candidates, *index, None, true, picked, now, busy,
            ));
        }
    }
    out
}

fn other_folders(
    kit: &Kit,
    band: &Band,
    candidates: &[AgentSessionCandidate],
    other: &[usize],
    picked: &HashSet<&str>,
    now: i64,
    busy: bool,
) -> El {
    let open = band.flipped.contains(OTHER_GROUP);
    let keys: Vec<String> = other.iter().map(|i| candidates[*i].path.clone()).collect();
    let header = group_header(
        kit,
        "welcome-other-folders".to_owned(),
        text(jsx!("Other folders"))
            .font(kit.ty.ui.lh(20.0))
            .color(kit.c.text_muted)
            .truncate()
            .shrink()
            .min_w(0.0),
        keys,
        picked,
        open,
        busy,
        row().grow(1.0).justify_end().child(
            text(t!(
                "{count, plural, one {{count} folder} other {{count} folders}}",
                count = other.len()
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        ),
    );
    let mut out = col().w_full().child(header);
    if open {
        for index in other {
            out = out.child(candidate_row(
                kit, candidates, *index, None, true, picked, now, busy,
            ));
        }
    }
    out
}

pub(crate) fn t3_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let busy = state.importing;
    let button = Button::new(if busy {
        t!("Importing…")
    } else {
        t!("Import", context = "verb")
    })
    .control_size(ControlSize::Small)
    .variant(if busy {
        ButtonVariant::Loading
    } else {
        ButtonVariant::Outline
    })
    .disabled(busy)
    .on_press(|state: &mut AppState| state.import_t3())
    .build(kit)
    .key("welcome-import-t3");
    let mut rows = vec![lead_row(
        kit,
        "welcome-t3-row",
        &icons::DOWNLOAD,
        &t!("Bring in your T3 Code projects"),
        t!("Copy your T3 Code projects and threads into Ochre. T3 Code is left untouched."),
        button,
    )];
    if let Some(line) = state.import_status.as_ref().filter(|_| !busy) {
        rows.push(
            row()
                .key("welcome-t3-result")
                .w_full()
                .pl(32.0)
                .py(4.0)
                .child(description(kit, line.clone()).grow(1.0).shrink().min_w(0.0)),
        );
    }
    rows
}

/// The Projects band, or nothing when there is nothing to offer.
pub(crate) fn projects_band(state: &AppState, kit: &Kit) -> Option<El> {
    let band = &state.welcome.as_deref()?.projects;
    let mut rows = Vec::new();
    if let Some(sources) = state.welcome_sources() {
        rows.extend(if band.requested {
            projects_rows(state, kit, &sources)
        } else {
            find_rows(state, kit, &sources)
        });
    }
    if band.t3_found {
        rows.extend(t3_rows(state, kit));
    }
    (!rows.is_empty()).then(|| band_with_key(kit, rows))
}

fn band_with_key(kit: &Kit, rows: Vec<El>) -> El {
    band(kit, &t!("Projects"), rows).key("welcome-projects")
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use ochre_wire::agent_sessions::AgentSessionGit;

    const NOW: i64 = 1_800_000_000_000;

    fn iso(ms: i64) -> String {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn cand(
        path: &str,
        threads: usize,
        days_ago: i64,
        remote: Option<&str>,
        git: bool,
    ) -> AgentSessionCandidate {
        AgentSessionCandidate {
            path: path.into(),
            title: path.rsplit('/').next().unwrap().into(),
            project_id: None,
            sources: vec![ProviderKind::ClaudeCode],
            thread_count: threads,
            last_active_at: Some(iso(NOW - days_ago * 86_400_000)),
            already_imported: false,
            git: git.then(|| AgentSessionGit {
                remote_key: remote.map(Into::into),
                repository: remote.map(|r| r.rsplit_once('/').map_or(r, |x| x.1).to_owned()),
            }),
        }
    }

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn recent_needs_git_three_threads_and_thirty_days() {
        assert!(is_recent(&cand("/a", 3, 5, Some("h/o/a"), true), NOW));
        assert!(!is_recent(&cand("/a", 2, 5, Some("h/o/a"), true), NOW));
        assert!(!is_recent(&cand("/a", 3, 31, Some("h/o/a"), true), NOW));
        assert!(!is_recent(&cand("/a", 3, 5, None, false), NOW));
        let mut future = cand("/a", 3, 0, None, true);
        future.last_active_at = Some(iso(NOW + 1000));
        assert!(!is_recent(&future, NOW));
        future.last_active_at = None;
        assert!(!is_recent(&future, NOW));
    }

    #[test]
    fn default_selection_is_recent_new_projects() {
        let list = vec![
            cand("/recent", 5, 1, Some("h/o/recent"), true),
            cand("/old", 5, 90, Some("h/o/old"), true),
            cand("/plain", 9, 1, None, false),
            cand("/known", 5, 1, Some("h/o/known"), true),
        ];
        let roots: HashSet<String> = [normalize("/known/")].into();
        let m = model(&list, &roots, NOW, None);
        assert_eq!(m.selected, keys(&["/recent"]));
        assert_eq!(m.default_keys, keys(&["/recent"]));
        assert!(m.new.contains("/old") && !m.new.contains("/known"));
        assert!(!m.partial);
    }

    #[test]
    fn default_keys_fall_back_to_new_then_all() {
        let list = vec![
            cand("/old", 5, 90, Some("h/o/old"), true),
            cand("/k", 1, 1, None, false),
        ];
        let m = model(&list, &HashSet::new(), NOW, None);
        assert_eq!(m.default_keys, keys(&["/old", "/k"]));
        assert!(m.selected.is_empty());
        let roots: HashSet<String> = [normalize("/old"), normalize("/k")].into();
        let m = model(&list, &roots, NOW, None);
        assert_eq!(m.default_keys, keys(&["/old", "/k"]));
    }

    #[test]
    fn a_scan_project_id_makes_it_not_new() {
        let mut c = cand("/p", 5, 1, Some("h/o/p"), true);
        c.project_id = Some(ProjectId::new());
        assert!(!is_new(&c, &HashSet::new()));
    }

    #[test]
    fn stored_selection_merges_known_and_opted_out() {
        let list = vec![
            cand("/a", 5, 1, Some("h/o/a"), true),
            cand("/b", 5, 1, Some("h/o/b"), true),
            cand("/c", 5, 1, Some("h/o/c"), true),
        ];
        let roots = HashSet::new();
        // /a and /b were listed and only /b picked; /c is new to the selection, so it is
        // judged by the defaults (recent and new: picked).
        let stored = Stored {
            known_keys: keys(&["/a", "/b"]),
            keys: keys(&["/b"]),
            opted_out: false,
        };
        let m = model(&list, &roots, NOW, Some(&stored));
        assert_eq!(m.selected, keys(&["/b", "/c"]));
        assert!(m.partial);
        let out = Stored {
            opted_out: true,
            ..stored
        };
        assert!(model(&list, &roots, NOW, Some(&out)).selected.is_empty());
    }

    #[test]
    fn main_box_looks_partial_unless_it_is_the_default_set() {
        let list = vec![
            cand("/a", 5, 1, Some("h/o/a"), true),
            cand("/b", 5, 90, Some("h/o/b"), true),
        ];
        let roots = HashSet::new();
        let default = Stored {
            known_keys: keys(&["/a", "/b"]),
            keys: keys(&["/a"]),
            opted_out: false,
        };
        assert!(!model(&list, &roots, NOW, Some(&default)).partial);
        let both = Stored {
            keys: keys(&["/a", "/b"]),
            ..default.clone()
        };
        assert!(!model(&list, &roots, NOW, Some(&both)).partial);
        let one = Stored {
            keys: keys(&["/b"]),
            ..default
        };
        assert!(model(&list, &roots, NOW, Some(&one)).partial);
    }

    #[test]
    fn group_tri_state() {
        assert_eq!(tri(0, 3), (false, false));
        assert_eq!(tri(2, 3), (false, true));
        assert_eq!(tri(3, 3), (true, false));
        assert_eq!(tri(0, 0), (false, false));
    }

    #[test]
    fn grouping_merges_remotes_and_sorts_by_activity_then_name() {
        let list = vec![
            cand("/w/app-a", 2, 5, Some("gh/o/app"), true),
            cand("/w/zed", 4, 1, Some("gh/o/zed"), true),
            cand("/w/app-b", 3, 2, Some("gh/o/app"), true),
            cand("/w/loose", 1, 1, None, true),
            cand("/w/plain", 1, 1, None, false),
        ];
        let (groups, other) = group(&list);
        assert_eq!(other, vec![4]);
        let labels: Vec<_> = groups.iter().map(|g| g.label.as_str()).collect();
        // zed (1 day) and loose (1 day) tie on time and sort by name; app's newest is 2 days.
        assert_eq!(labels, ["loose", "zed", "app"]);
        let app = &groups[2];
        assert_eq!(app.members, vec![0, 2]);
        assert_eq!(app.thread_count, 5);
        assert_eq!(app.last_active_at, list[2].last_active_at);
        assert_eq!(app.key, "remote:gh/o/app");
        assert_eq!(groups[0].key, "path:/w/loose");
    }

    #[test]
    fn paths_keep_their_folder_name() {
        assert_eq!(
            split_path("/home/me/code/app"),
            ("app".into(), "/home/me/code/".into())
        );
        assert_eq!(
            split_path("C:\\Users\\me\\app\\"),
            ("app".into(), "C:\\Users\\me\\".into())
        );
        assert_eq!(split_path("C:\\"), ("C:\\".into(), String::new()));
        assert_eq!(
            split_path("\\\\host\\share"),
            ("\\\\host\\share".into(), String::new())
        );
        assert_eq!(
            split_path("\\\\host\\share\\dir"),
            ("dir".into(), "\\\\host\\share\\".into())
        );
        assert_eq!(split_path("/"), ("/".into(), String::new()));
        assert_eq!(split_path("name"), ("name".into(), String::new()));
    }

    #[test]
    fn ages_say_now_under_a_minute() {
        let at = |ms: i64| iso(NOW - ms);
        assert_eq!(age(Some(&at(30_000)), NOW), "now");
        assert_eq!(age(Some(&at(5 * 60_000)), NOW), "5m");
        assert_eq!(age(Some(&at(3 * 3_600_000)), NOW), "3h");
        assert_eq!(age(Some(&at(2 * 86_400_000)), NOW), "2d");
        assert_eq!(age(None, NOW), "");
    }

    fn result(path: &str, imported: usize, skipped: usize, failed: bool) -> CandidateResult {
        CandidateResult {
            project: (!path.is_empty()).then(ProjectId::new),
            imported,
            skipped,
            failed,
        }
    }

    #[test]
    fn warnings_use_t3_sentences() {
        let w = |results| Outcome { results }.warning();
        assert_eq!(w(vec![result("/a", 2, 0, false)]), None);
        assert_eq!(
            w(vec![result("/a", 2, 1, false)]).as_deref(),
            Some("Imported 2 threads. 1 thread could not be imported.")
        );
        assert_eq!(
            w(vec![result("/a", 0, 3, false)]).as_deref(),
            Some("3 threads could not be imported.")
        );
        assert_eq!(
            w(vec![result("/a", 1, 0, false), result("/b", 0, 0, true)]).as_deref(),
            Some("Imported 1 thread. Some thread history could not be imported.")
        );
        assert_eq!(
            w(vec![result("/a", 0, 0, true)]).as_deref(),
            Some("Could not import thread history.")
        );
    }

    #[test]
    fn landing_prefers_a_project_with_threads_then_a_finished_one() {
        let first = result("/a", 0, 0, false);
        let second = result("/b", 3, 0, false);
        let want = second.project.clone();
        assert_eq!(
            Outcome {
                results: vec![first, second]
            }
            .landing(),
            want
        );
        let done = result("/a", 0, 0, false);
        let want = done.project.clone();
        assert_eq!(
            Outcome {
                results: vec![result("/x", 0, 0, true), done]
            }
            .landing(),
            want
        );
        assert_eq!(Outcome::default().landing(), None);
    }
}
